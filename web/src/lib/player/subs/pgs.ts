// PGS picture subtitles (Blu-ray), drawn by libpgs-js on a canvas over the video.
import type { SubtitleRenderer } from './types';

export class PgsSubRenderer implements SubtitleRenderer {
  private r: { dispose(): void; ready: Promise<void> } | null = null;
  private dead = false;

  constructor(
    private video: HTMLVideoElement,
    private subUrl: string
  ) {}

  async start(): Promise<void> {
    const [{ PgsRenderer }, worker] = await Promise.all([import('libpgs'), import('libpgs/dist/libpgs.worker.js?url')]);
    if (this.dead) return;
    const r = new PgsRenderer({ video: this.video, subUrl: this.subUrl, workerUrl: worker.default, mode: 'workerWithoutOffscreenCanvas' as never });
    this.r = r;
    await r.ready;
  }

  tick(): void {}

  destroy(): void {
    this.dead = true;
    try {
      this.r?.dispose();
    } catch {
      /* already gone */
    }
    this.r = null;
  }
}
