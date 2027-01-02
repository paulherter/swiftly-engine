// The browser's own <video>: the file with Range (direct) or HLS through hls.js (Safari: its own player). Subtitles are
// drawn by the renderer of their format on top.
import { isHls, stallNudge, type StallState } from '../logic';
import { AssRenderer } from '../subs/ass';
import { PgsSubRenderer } from '../subs/pgs';
import type { SubtitleRenderer } from '../subs/types';
import { VttRenderer } from '../subs/vtt';
import type { Band } from '../cuebox';
import type { SubPosition } from '../sublook';
import { guardSlowFrags } from './abr-guard';
import { liveAbr, steadyLevels } from './live-abr';
import { startKbps } from '../live-ladder';
import { levelId } from '../levels';
import type { EngineEvent, PlaybackEngine, QualityLevel, SubtitleSpec } from './types';

/** Safari (and every browser on an iPhone) plays HLS best with its own player. Chrome says it can as well, but its player offers no
 * choice of quality, so everybody else gets hls.js. A browser that cannot run hls.js keeps what it has. */
export function ownHlsPlayer(v: Pick<HTMLVideoElement, 'canPlayType'>, vendor = navigator.vendor, mse = 'MediaSource' in globalThis): boolean {
  if (!v.canPlayType('application/vnd.apple.mpegurl')) return false;
  return vendor.startsWith('Apple') || !mse;
}

/**
 * The last piece of a film has no sound when the sound stops before it begins. It then adds nothing to what is buffered in both,
 * hls.js calls it a gap and never ends the stream: the picture stands where the sound stopped. It is loaded, so it counts as the
 * end. The tracker is not in the typings; a missing one is left alone.
 */
function countLastPiece(h: import('hls.js').default, frag: import('hls.js').Fragment): void {
  if (!frag.gap || !frag.endList || frag.type !== 'main') return;
  frag.gap = undefined;
  (h as unknown as { streamController?: { fragmentTracker?: { fragBuffered?: (f: unknown, force: boolean) => void } } }).streamController?.fragmentTracker?.fragBuffered?.(frag, true);
}

export class NativeEngine implements PlaybackEngine {
  path: 'direct' | 'hls' = 'direct';
  private stopHls: (() => void) | null = null;
  private hls: import('hls.js').default | null = null;
  private subs: SubtitleRenderer | null = null;
  private subPosition: SubPosition = 'bottom';
  private controlsH = 0;
  private subAvoid: Band[] = [];
  private converted = false;
  private listeners = new Set<(e: EngineEvent) => void>();
  /** Counts loads and subtitle switches: an answer that comes late for an older one is dropped. */
  private gen = 0;
  private subGen = 0;
  private gapTimer: ReturnType<typeof setInterval> | undefined;

  /** What the line carries, from the pieces of the film that runs; undefined while that is not known. */
  lineKbps: number | undefined;

  constructor(private video: HTMLVideoElement) {}

  get currentTime() {
    return this.video.currentTime;
  }
  get duration() {
    return this.video.duration;
  }

  on(l: (e: EngineEvent) => void) {
    this.listeners.add(l);
    return () => void this.listeners.delete(l);
  }
  private emit(e: EngineEvent) {
    for (const l of this.listeners) l(e);
  }

  async load(url: string, startS: number, lineKbps?: number): Promise<void> {
    // A list of qualities the server converts to while the film plays.
    const listed = url.includes('/levels/master.m3u8');
    const converted = listed || url.includes('/transcode/master.m3u8');
    const my = ++this.gen;
    clearInterval(this.gapTimer);
    this.stopHls?.();
    this.stopHls = null;
    this.lineKbps = undefined;
    const v = this.video;
    this.path = isHls(url) ? 'hls' : 'direct';
    if (this.path === 'hls' && !ownHlsPlayer(v)) {
      const { default: Hls } = await import('hls.js');
      if (my !== this.gen) return;
      if (!Hls.isSupported()) return this.emit({ type: 'unsupported' });
      // The ladder starts on the level the measured line can carry; from then on hls.js' own ABR switches.
      // No test download of the first segment (testBandwidth): it cost a whole segment (about 1.4 s on 5 Mbit) that was
      // thrown away. The measured line speed seeds the estimate instead, so the first segment is the real one.
      const h = new Hls({
        startPosition: startS,
        startLevel: -1,
        capLevelToPlayerSize: false,
        abrBandWidthFactor: 0.8,
        abrBandWidthUpFactor: 0.65,
        testBandwidth: false,
        // Estimate half-lives in seconds of segment download time (hls.js default 3 / 9). A 6 s segment of a
        // 8.9 Mbit level on a 3 Mbit line moved the estimate only to ~60 % of the way, so the ladder stepped down
        // over several slow segments (31 s) and up just as slowly (45 s). Up still needs the slow estimate
        // and the 0.65 factor, so a short burst does not switch up.
        abrEwmaFastVoD: 2,
        abrEwmaSlowVoD: 5,
        // A small buffer lets the ABR notice a falling line in seconds (with 30 s ahead it kept the high level for
        // 57 s after a 20 -> 3 Mbit drop); 15 s still rides out the 2 s segments of a 3 Mbit line.
        maxBufferLength: 15,
        maxMaxBufferLength: 30,
        ...(lineKbps && lineKbps > 0 ? { abrEwmaDefaultEstimate: lineKbps * 1000 } : {}),
        ...(converted ? { abrController: liveAbr(Hls, listed), abrEwmaDefaultEstimate: startKbps(lineKbps) * 1000 } : {}),
        // Most levels of this list lie there: it starts on the best one the line carries, as the server names it.
        ...(listed ? { abrEwmaDefaultEstimate: (lineKbps || 5000) * 800 } : {})
      });
      this.hls = h;
      this.converted = converted;
      // hls.js' own emergency step-down never reaches the lowest level of our ladder (see abr-guard.ts).
      const ahead = () => {
        const b = v.buffered;
        return b.length ? Math.max(0, b.end(b.length - 1) - v.currentTime) : 0;
      };
      guardSlowFrags(h, Hls, ahead, listed);
      if (converted) steadyLevels(h, Hls, ahead);
      // Lab runs (G9) attach a probe here to log level switches and stalls; nothing sets it in normal use.
      (globalThis as { __hlsProbe?: (h: unknown, H: unknown) => void }).__hlsProbe?.(h, Hls);
      const report = () => {
        const levels: QualityLevel[] = h.levels.map((l) => ({
          height: l.height,
          bitrateKbps: Math.round(l.bitrate / 1000),
          id: l.url.map(levelId).find(Boolean),
          original: l.url.some((u) => u.includes('main.m3u8') && !u.includes('/transcode/'))
        }));
        this.emit({ type: 'quality', levels, current: h.currentLevel, auto: h.autoLevelEnabled });
      };
      h.on(Hls.Events.MANIFEST_PARSED, report);
      h.on(Hls.Events.LEVEL_SWITCHED, report);
      h.on(Hls.Events.FRAG_BUFFERED, (_e, d) => countLastPiece(h, d.frag));
      h.loadSource(url);
      h.attachMedia(v);
      h.on(Hls.Events.ERROR, (_e, d) => {
        if (d.fatal) this.emit({ type: 'fatal', message: d.type === Hls.ErrorTypes.NETWORK_ERROR ? 'network' : 'media' });
      });
      let pieces = 0;
      h.on(Hls.Events.FRAG_LOADED, (_e, d) => {
        // The first ones still carry the guess it started with.
        if (d.frag.type === 'main' && ++pieces >= 3) this.lineKbps = Math.round(h.bandwidthEstimate / 1000);
      });
      this.stopHls = () => {
        h.destroy();
        if (this.hls === h) this.hls = null;
      };
    } else {
      v.src = url;
      if (startS > 0) v.addEventListener('loadedmetadata', () => my === this.gen && (v.currentTime = startS), { once: true });
      this.watchGaps();
    }
    void v.play().catch(() => {});
  }

  /** Native playback (Safari HLS, direct files) can stand still while playing with media buffered: nudge it
   * (hls.js does this itself). */
  private watchGaps() {
    clearInterval(this.gapTimer);
    const v = this.video;
    let last = -1;
    const st: StallState = { started: false, stalledS: 0, nudges: 0 };
    this.gapTimer = setInterval(() => {
      if (v.paused || v.seeking || v.readyState < 1) return (last = -1), (st.stalledS = 0), undefined;
      if (v.currentTime !== last) {
        // Progress ends the stall; the first change after a reading means playback really started.
        if (last >= 0) st.started = true;
        last = v.currentTime;
        st.stalledS = 0;
        st.nudges = 0;
        return undefined;
      }
      st.stalledS++;
      const ranges: Array<[number, number]> = [];
      for (let i = 0; i < v.buffered.length; i++) ranges.push([v.buffered.start(i), v.buffered.end(i)]);
      const to = stallNudge(v.currentTime, ranges, st);
      if (to !== null) {
        st.nudges++;
        st.stalledS = 0;
        v.currentTime = to;
      }
    }, 1000);
  }

  /** A level of the running list, -1 = by itself. */
  setQuality(level: number) {
    const h = this.hls;
    if (!h) return;
    // Every change of a conversion starts the encoder anew: what is loaded plays on meanwhile.
    if (!this.converted) h.currentLevel = level;
    else if (level < 0) h.loadLevel = -1;
    else if (!this.video.readyState) h.startLevel = h.loadLevel = level;
    else h.nextLevel = level;
  }
  /** Loads nothing more and plays what is there (`on`), or loads on. Safari's own player and a file cannot be told. */
  hold(on: boolean) {
    if (on) this.hls?.stopLoad();
    else this.hls?.startLoad();
  }
  play() {
    return this.video.play();
  }
  pause() {
    this.video.pause();
  }
  seek(s: number) {
    this.video.currentTime = s;
  }
  tick() {
    this.subs?.tick();
  }
  private vtt(r: VttRenderer): VttRenderer {
    r.setControlsHeight(this.controlsH, this.subAvoid);
    r.setPosition(this.subPosition);
    return r;
  }
  /** The subtitle position choice; text subtitles move, ASS and picture subtitles keep their own place. */
  setSubPosition(p: SubPosition): void {
    this.subPosition = p;
    if (this.subs instanceof VttRenderer) this.subs.setPosition(p);
  }
  /** The control bar's height over the picture (0 = hidden): text cues sit above it. */
  setSubControlsHeight(h: number, avoid: Band[] = []): void {
    if (this.subs instanceof VttRenderer) this.subs.setControlsHeight(h, avoid);
    this.controlsH = h;
    this.subAvoid = avoid;
  }
  async setSubtitle(spec: SubtitleSpec | null): Promise<void> {
    const my = ++this.subGen;
    this.subs?.destroy();
    this.subs = null;
    if (!spec) return;
    const at = () => this.video.currentTime * 1000;
    const r: SubtitleRenderer =
      spec.format === 'ass'
        ? new AssRenderer(this.video, spec.url(0), spec.fontUrls)
        : spec.format === 'pgs'
          ? new PgsSubRenderer(this.video, spec.url(0))
          : this.vtt(new VttRenderer(this.video, () => spec.url(at())));
    this.subs = r;
    try {
      await r.start();
    } catch (e) {
      if (this.subs === r) this.subs = null;
      r.destroy();
      throw e;
    }
    // A newer switch came while this one started: it owns the screen now.
    if (my !== this.subGen) r.destroy();
  }

  /** Lets go of the title: silent at once and nothing loaded. Taking the <video> out of the page is not enough: it can go on
   * playing (or start late) without a page, and only without a source does the browser close its connection. */
  unload() {
    clearInterval(this.gapTimer);
    this.gen++;
    this.subGen++;
    this.subs?.destroy();
    this.subs = null;
    this.stopHls?.();
    this.stopHls = null;
    this.video.pause();
    this.video.removeAttribute('src');
    this.video.load();
  }
  destroy() {
    this.listeners.clear();
    this.unload();
  }
}
