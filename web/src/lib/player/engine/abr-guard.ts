// Early step-down for a segment in flight.
//
// hls.js' own abandon rule (abr-controller `_abandonRulesCheck`) cannot help the ladder of the engine: it tries the levels
// below the loading one only down to, but not including, the lowest level, and the original (copy-remux) level sorts ABOVE
// the 8.9 Mbit prepared level (its peak BANDWIDTH is higher). A drop from 20 to 3 Mbit therefore always ends in "no level
// below fits, keep loading": the 8-9 s segment of the original level finishes first (13-15 s) and only then the ladder
// steps down. This guard watches the speed of the segment in flight (stats.loaded grows with every chunk) and, when the
// line cannot carry the level in real time, picks the level the measured speed can carry at once and, if the rest of the
// segment would outlast the buffer, aborts it like hls.js does for its own emergency switch.
import type Hls from 'hls.js';
import type { Fragment } from 'hls.js';

/** Do not judge before this much streaming time and data: TCP ramp-up and the first chunk lie about the speed. */
export const MIN_STREAM_MS = 1500;
export const MIN_BYTES = 100_000;
/** The line is too slow for the level when its speed is below this share of the level's bitrate. */
export const SLOW_SHARE = 0.75;
/** A level fits a line when its bitrate is at most this share of the measured speed (same as abrBandWidthFactor). */
export const FIT_SHARE = 0.8;

/** Level to step down to, or null to leave things alone. `levelKbps[i]` is the bitrate of level i, in any order. */
export function slowFragTarget(o: { levelKbps: number[]; level: number; loadedBytes: number; streamingMs: number; /** levels that are converted only when somebody takes them */ live?: boolean[]; /** nothing comes any more: the mean of the piece is no speed of a line */ gone?: boolean }): number | null {
  const cur = o.levelKbps[o.level];
  if (cur === undefined || o.streamingMs < MIN_STREAM_MS || o.loadedBytes < MIN_BYTES) return null;
  const rate = (o.loadedBytes * 8) / o.streamingMs; // kbit/s
  if (rate >= SLOW_SHARE * cur) return null;
  let best = -1;
  let lowest = -1;
  o.levelKbps.forEach((k, i) => {
    if (k >= cur) return;
    // Where nothing fits the line is gone for a moment: no reason to begin a conversion.
    if (lowest < 0 || (k < o.levelKbps[lowest] && !o.live?.[i]) || (o.live?.[lowest] && !o.live[i])) lowest = i;
    if (k <= FIT_SHARE * rate && !(o.gone && o.live?.[i]) && (best < 0 || k > o.levelKbps[best])) best = i;
  });
  const t = best >= 0 ? best : lowest;
  return t >= 0 ? t : null;
}

/** The step-down is fed to hls.js' bandwidth estimator as this many seconds of streaming at the measured speed. */
export const FEED_SECONDS = 30;

/** One estimator sample (duration in ms, bytes) that says "the line carries `rateKbps`", weighted like FEED_SECONDS of streaming. */
export function feedSample(rateKbps: number): { durationMs: number; bytes: number } {
  const durationMs = FEED_SECONDS * 1000;
  return { durationMs, bytes: Math.round((rateKbps * durationMs) / 8) };
}

type Estimating = { abrController?: { bwEstimator?: { sample?: (durationMs: number, bytes: number) => void } } };

/**
 * After a step-down hls.js still holds the fast line's estimate (its EWMA only learns from finished segments) and would step up
 * again 2.75 s later (G9 data-fix/drop-1.json: 20 to 3 Mbit, est 18779 kbit/s at the switch). Feed it the measured speed so the
 * estimate falls with the level. `abrController.bwEstimator` is not in the typings; a missing one is left alone.
 */
export function feedEstimate(h: Hls, rateKbps: number): boolean {
  const est = (h as unknown as Estimating).abrController?.bwEstimator;
  if (!est?.sample || !(rateKbps > 0)) return false;
  const s = feedSample(rateKbps);
  est.sample(s.durationMs, s.bytes);
  return true;
}

/** Seconds the rest of a segment needs at the measured speed. */
export function restSeconds(expectedBytes: number, loadedBytes: number, streamingMs: number): number {
  if (loadedBytes <= 0 || streamingMs <= 0) return Infinity;
  return Math.max(0, expectedBytes - loadedBytes) / (loadedBytes / (streamingMs / 1000));
}

/** The speed of the last half second of a piece: after a gap the line may be back although the piece as a whole took long. */
export class LatestSpeed {
  private at: { t: number; bytes: number }[] = [];
  /** kbit/s, or undefined while there is not enough to say. */
  note(t: number, bytes: number): number | undefined {
    this.at.push({ t, bytes });
    while (this.at.length > 2 && t - this.at[1].t >= 500) this.at.shift();
    const first = this.at[0];
    return t - first.t >= 400 ? ((bytes - first.bytes) * 8) / (t - first.t) : undefined;
  }
}

/** Attach the guard to one hls.js instance (auto level only). It stops with the instance. */
export function guardSlowFrags(h: Hls, H: typeof Hls, bufferAhead: () => number, listed = false): void {
  let timer: ReturnType<typeof setInterval> | undefined;
  const stop = () => {
    clearInterval(timer);
    timer = undefined;
  };
  let latest = new LatestSpeed();
  const check = (frag: Fragment) => {
    const st = frag.stats;
    if (!h.autoLevelEnabled || st.aborted || (st.loaded && st.loaded === st.total)) return stop();
    const first = st.loading.first;
    if (!first) return;
    const streamingMs = performance.now() - first;
    const now = latest.note(performance.now(), st.loaded);
    // The line is back: what was lost in the gap says nothing about it.
    if (listed && now !== undefined && now >= h.levels[frag.level].bitrate / 1000) return;
    const gone = now !== undefined && now * streamingMs < st.loaded * 8 * 0.25;
    const levelKbps = h.levels.map((l) => l.bitrate / 1000);
    const target = slowFragTarget({ levelKbps, level: frag.level, loadedBytes: st.loaded, streamingMs, gone, live: listed ? h.levels.map((l) => l.url.some((u) => u.includes('/transcode/'))) : undefined });
    if (target === null) return;
    stop();
    feedEstimate(h, (st.loaded * 8) / streamingMs);
    const expected = (frag.duration * h.levels[frag.level].bitrate) / 8;
    h.nextLoadLevel = h.nextAutoLevel = target;
    if (restSeconds(expected, st.loaded, streamingMs) > bufferAhead() * 0.8) {
      frag.abortRequests();
      h.trigger(H.Events.FRAG_LOAD_EMERGENCY_ABORTED, { frag, part: null, stats: st });
    }
  };
  h.on(H.Events.FRAG_LOADING, (_e, d) => {
    stop();
    if (d.frag.type !== 'main' || d.frag.bitrateTest) return;
    latest = new LatestSpeed();
    timer = setInterval(() => check(d.frag), 250);
  });
  h.on(H.Events.FRAG_LOADED, stop);
  h.on(H.Events.FRAG_LOAD_EMERGENCY_ABORTED, stop);
  h.on(H.Events.DESTROYING, stop);
}
