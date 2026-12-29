// The experimental side-audio path: the picture plays from the engine as it is, its own sound is muted, and the
// chosen audio track (a cached MKA from `GET /play/{id}/audio/{n}`) is decoded by our own wasm in a worker, queued
// in a shared ring and played by an AudioWorklet. A drift controller keeps it on the picture.
import workletUrl from './processor.worklet?worker&url';
import AudioWorker from './audio.worker?worker';
import { DriftController } from './drift';
import { createRing, ringPositionMs, setRatio, type RingInit } from './ring';

/** One state, never loose flags. */
export type SideState = { kind: 'idle' } | { kind: 'starting' } | { kind: 'running' } | { kind: 'failed'; message: string };

export class SideAudio {
  state: SideState = { kind: 'idle' };
  private ctx: AudioContext | null = null;
  private worker: Worker | null = null;
  private ring: RingInit | null = null;
  private timer: ReturnType<typeof setInterval> | undefined;
  private drift = new DriftController();
  private listeners = new Set<(s: SideState) => void>();
  private offVideo: (() => void)[] = [];
  /** Counters for the proof: how often the controller acted. */
  stats = { nudges: 0, resyncs: 0 };

  constructor(private video: HTMLVideoElement) {}

  onState(l: (s: SideState) => void) {
    this.listeners.add(l);
    return () => void this.listeners.delete(l);
  }
  private set(s: SideState) {
    this.state = s;
    for (const l of this.listeners) l(s);
  }

  /** `url` = the audio route with its signature, absolute. */
  async start(url: string): Promise<void> {
    this.set({ kind: 'starting' });
    try {
      const ctx = new AudioContext({ latencyHint: 'playback' });
      this.ctx = ctx;
      await ctx.audioWorklet.addModule(workletUrl);
      const ring = createRing(2, Math.round(ctx.sampleRate * 2), ctx.sampleRate);
      this.ring = ring;
      const node = new AudioWorkletNode(ctx, 'side-audio', { numberOfInputs: 0, outputChannelCount: [2], processorOptions: { ring } });
      node.connect(ctx.destination);
      const worker = new AudioWorker();
      this.worker = worker;
      await new Promise<void>((ok, fail) => {
        worker.onmessage = (e: MessageEvent<{ type: string; message?: string }>) => {
          if (e.data.type === 'ready') ok();
          else if (e.data.type === 'error') fail(new Error(e.data.message));
        };
        worker.postMessage({ type: 'init', ring, url, base: document.baseURI, startMs: this.video.currentTime * 1000 });
      });
      // From here the picture's own sound is off and ours is on.
      this.video.muted = true;
      const v = this.video;
      const on = (t: string, f: () => void) => {
        v.addEventListener(t, f);
        this.offVideo.push(() => v.removeEventListener(t, f));
      };
      on('seeking', () => this.resync());
      on('pause', () => void ctx.suspend());
      on('waiting', () => void ctx.suspend());
      on('playing', () => void ctx.resume());
      if (!v.paused) await ctx.resume();
      this.timer = setInterval(() => this.tick(), 100);
      this.set({ kind: 'running' });
    } catch (e) {
      this.stop();
      this.set({ kind: 'failed', message: e instanceof Error ? e.message : String(e) });
    }
  }

  private resync() {
    this.worker?.postMessage({ type: 'seek', ms: this.video.currentTime * 1000 });
    this.stats.resyncs++;
  }

  private tick() {
    if (!this.ring || this.video.paused || this.video.seeking) return;
    const a = this.drift.step(ringPositionMs(this.ring), this.video.currentTime * 1000);
    if (a.kind === 'resync') this.resync();
    else if (a.kind === 'nudge') {
      setRatio(this.ring, a.ratio);
      this.stats.nudges++;
    } else setRatio(this.ring, 1);
  }

  stop() {
    clearInterval(this.timer);
    for (const f of this.offVideo) f();
    this.offVideo = [];
    this.worker?.postMessage({ type: 'stop' });
    this.worker?.terminate();
    this.worker = null;
    void this.ctx?.close();
    this.ctx = null;
    this.ring = null;
    this.video.muted = false;
    if (this.state.kind !== 'failed') this.state = { kind: 'idle' };
  }
}
