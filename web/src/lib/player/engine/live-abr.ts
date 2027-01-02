// Automatic quality for a film the server converts while it plays.
//
// Two things differ from finished files. A piece may wait for the encoder before its first byte: that wait says nothing about the
// line. And every change of the level starts the encoder anew, so a change has to be worth it.
import type Hls from 'hls.js';
import type { FragLoadedData, FragLoadingData, Events, HlsConfig } from 'hls.js';

/** After a change of the level nothing goes up again for this long; going down is always allowed. */
export const HOLD_MS = 12_000;
export const MAX_HOLD_MS = 120_000;
/** Down again this soon after going up: going up was wrong, the next try waits twice as long. */
export const REGRET_MS = 60_000;

export type Hold = { ms: number; upAt: number };
export const newHold = (): Hold => ({ ms: HOLD_MS, upAt: -Infinity });
/** What a change at `now` makes of the wait before the next step up. */
export function afterChange(h: Hold, up: boolean, now: number): Hold {
  if (up) return { ms: h.ms, upAt: now };
  return { ms: now - h.upAt < REGRET_MS ? Math.min(h.ms * 2, MAX_HOLD_MS) : HOLD_MS, upAt: -Infinity };
}

/** The parts of hls.js' controller that are changed here; its typings hide two of them. */
type AbrInside = {
  onFragLoading(e: Events.FRAG_LOADING, d: FragLoadingData): void;
  onFragLoaded(e: Events.FRAG_LOADED, d: FragLoadedData): void;
  getTimeToLoadFrag(firstByteS: number, bandwidth: number, bits: number, isSwitch: boolean): number;
  clearTimer(): void;
  bwEstimator?: { sample(ms: number, bytes: number): void };
};

/** What a piece counts at least when it came far quicker than it plays. */
const QUICK_MS = 1500;
/**
 * hls.js weighs a piece by the time it took. On a line that is fast again the small pieces of a low level take no time at all, and the
 * film stayed low for over a minute. This is the weight that is missing; a single quick piece still does not lift the level.
 */
export function quickPiece(p: { tookMs: number; bytes: number; durationS: number }): { ms: number; bytes: number } | undefined {
  if (!(p.tookMs > 0) || p.bytes < 100_000 || p.tookMs > p.durationS * 250 || p.tookMs >= QUICK_MS) return undefined;
  const ms = QUICK_MS - p.tookMs;
  return { ms, bytes: Math.round((p.bytes / p.tookMs) * ms) };
}

/**
 * hls.js' own controller, measuring only from the first byte on. Its rule for a piece in flight counts the wait for the encoder as a
 * slow line (after a jump it would go down at once), so that one is off: `guardSlowFrags` does it from the first byte.
 */
export function liveAbr(H: typeof Hls, listed = false): HlsConfig['abrController'] {
  const Base = H.DefaultConfig.abrController as unknown as new (h: Hls) => AbrInside;
  return class extends Base {
    /** The files of a film may be packed differently (HEVC beside H.264). hls.js stays within one kind; the browser can change it. */
    constructor(h: Hls) {
      super(h);
      if (listed) h.on(H.Events.MANIFEST_PARSED, (_e, d) => {
        if (new Set(d.levels.map((l) => l.codecSet)).size > 1) for (const l of d.levels) (l as { codecSet: string }).codecSet = 'any';
      });
    }
    override onFragLoading(e: Events.FRAG_LOADING, d: FragLoadingData) {
      super.onFragLoading(e, d);
      this.clearTimer();
    }
    override onFragLoaded(e: Events.FRAG_LOADED, d: FragLoadedData) {
      super.onFragLoaded(e, d);
      const l = d.frag.stats.loading;
      if (l.first > l.start) l.start = l.first;
      const more = listed && quickPiece({ tookMs: l.end - l.start, bytes: d.frag.stats.loaded, durationS: d.frag.duration });
      if (more && d.frag.type === 'main') this.bwEstimator?.sample(more.ms, more.bytes);
    }
    /** Nor does that wait come with every piece: a level is judged by the line alone. A change by hand still leaves time for it. */
    override getTimeToLoadFrag(_firstByteS: number, bandwidth: number, bits: number) {
      return bits / bandwidth;
    }
  } as unknown as HlsConfig['abrController'];
}

/** So many pieces in a row that take as long to come as to watch, with a good part of it waiting for the first byte: the server is too slow for this level. */
export const SLOW_PIECES = 3;
const SLOW_SHARE = 0.95;
const WAIT_SHARE = 0.25;
/** With this much loaded there is no hurry: a server that is ahead takes its time on purpose. */
const CALM_S = 9;

/** Counts pieces the server was too slow for. The first one of a level or after a jump waits for the start of the encoder and does not count. */
export class EncoderPace {
  private level = -1;
  private sn = -1;
  private slow = 0;
  note(p: { level: number; sn: number; waitMs: number; tookMs: number; durationS: number; aheadS: number }): boolean {
    const follows = p.level === this.level && p.sn === this.sn + 1;
    this.level = p.level;
    this.sn = p.sn;
    this.slow = follows && p.aheadS < CALM_S && p.tookMs > p.durationS * 1000 * SLOW_SHARE && p.waitMs > p.durationS * 1000 * WAIT_SHARE ? this.slow + 1 : 0;
    return this.slow >= SLOW_PIECES;
  }
}

/** Keeps the automatic from going up too soon after a change, and off a level the server cannot make in time. Stops with the instance. */
export function steadyLevels(h: Hls, H: typeof Hls, aheadS: () => number): void {
  let hold = newHold();
  let level = -1;
  let ceiling = Infinity;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const pace = new EncoderPace();
  const cap = (n: number) => (h.autoLevelCapping = Math.min(n, ceiling) >= h.levels.length ? -1 : Math.min(n, ceiling));
  h.on(H.Events.LEVEL_SWITCHING, (_e, d) => {
    clearTimeout(timer);
    const from = level;
    level = d.level;
    if (!h.autoLevelEnabled) return void cap(Infinity);
    if (from >= 0) hold = afterChange(hold, d.level > from, performance.now());
    cap(d.level);
    timer = setTimeout(() => cap(Infinity), hold.ms);
  });
  let asked = 0;
  h.on(H.Events.FRAG_LOADING, (_e, d) => {
    if (d.frag.type === 'main') asked = performance.now();
  });
  h.on(H.Events.FRAG_LOADED, (_e, d) => {
    const f = d.frag;
    if (f.type !== 'main' || typeof f.sn !== 'number') return;
    const slow = pace.note({ level: f.level, sn: f.sn, waitMs: f.stats.loading.first - asked, tookMs: f.stats.loading.end - asked, durationS: f.duration, aheadS: aheadS() });
    if (slow && f.level > 0 && h.autoLevelEnabled) cap((ceiling = f.level - 1));
  });
  h.on(H.Events.DESTROYING, () => clearTimeout(timer));
}
