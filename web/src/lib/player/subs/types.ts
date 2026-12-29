/** Draws one subtitle track over the video. Switching tracks swaps the renderer; the video never reloads. */
export interface SubtitleRenderer {
  /** Resolves once the first cues can show; rejects when this renderer cannot run here (the caller falls back). */
  start(): Promise<void>;
  /** The playhead moved (timeupdate/seeked): renderers that read in parts use it. */
  tick(): void;
  destroy(): void;
}
