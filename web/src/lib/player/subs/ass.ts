// ASS/SSA with the fonts of the MKV, drawn by JASSUB (libass in WebAssembly, in a worker) on a canvas over the video.
import type { SubtitleRenderer } from './types';

export class AssRenderer implements SubtitleRenderer {
  private j: {
    destroy(): Promise<void>;
    ready: Promise<void>;
    renderer?: { _drawCapture(time: number): Promise<{ data: Uint8ClampedArray } | undefined> };
    manualRender(data: { mediaTime: number; width: number; height: number }, repaint?: boolean): Promise<void>;
  } | null = null;
  private dead = false;
  // Time of the last frame callback. Safari/WebKit delivers requestVideoFrameCallback only for frames it composites
  // (not while paused after a seek, rarely when the page is not painted), so the cues would stay blank.
  private lastFrame = 0;
  private watch = (): void => {
    this.lastFrame = performance.now();
    if (!this.dead) this.video.requestVideoFrameCallback(this.watch);
  };

  constructor(
    private video: HTMLVideoElement,
    private subUrl: string,
    private fontUrls: string[]
  ) {}

  async start(): Promise<void> {
    const [{ default: JASSUB }, worker, wasm, modern] = await Promise.all([
      import('jassub'),
      import('jassub/dist/worker/worker.js?worker&url'),
      import('jassub/dist/wasm/jassub-worker.wasm?url'),
      import('jassub/dist/wasm/jassub-worker-modern.wasm?url')
    ]);
    if (this.dead) return;
    const j = new JASSUB({
      video: this.video,
      subUrl: this.subUrl,
      fonts: this.fontUrls,
      workerUrl: worker.default,
      wasmUrl: wasm.default,
      modernWasmUrl: modern.default,
      // Fonts that are not in the file come from the browser's own, never from a third-party server (CSP: connect 'self').
      queryFonts: 'local'
    });
    this.j = j;
    if ('requestVideoFrameCallback' in this.video) this.video.requestVideoFrameCallback(this.watch);
    await j.ready;
    // Debug only (tests): counts the non-transparent pixels libass puts on the worker canvas at `time`. Screenshots of
    // an OffscreenCanvas are unreliable in WebKit, so the smoke script asks the worker for its own pixels instead.
    if (localStorage.getItem('swiftly.debug') === '1') {
      (window as unknown as { __assPixels?: (t: number) => Promise<number> }).__assPixels = async (t) => {
        const r = await this.j?.renderer?._drawCapture(t);
        let n = 0;
        if (r) for (let i = 3; i < r.data.length; i += 4) if (r.data[i]) n++;
        return n;
      };
    }
  }

  /** timeupdate/seeked: draws the current time itself when the browser has not called back for a while. */
  tick(): void {
    const v = this.video;
    if (!this.j || this.dead || !v.videoWidth) return;
    if (!v.paused && performance.now() - this.lastFrame < 400) return;
    void this.j.manualRender({ mediaTime: v.currentTime, width: v.videoWidth, height: v.videoHeight }, v.paused).catch(() => {});
  }

  destroy(): void {
    this.dead = true;
    void this.j?.destroy().catch(() => {});
    this.j = null;
  }
}
