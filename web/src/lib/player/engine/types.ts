import type { PlayPath, SubFormat } from '../logic';

/** What the controls see of any way to play; they never know which one runs. */
export type EngineEvent =
  | { type: 'fatal'; message: string }
  | { type: 'unsupported' }
  | { type: 'quality'; levels: QualityLevel[]; current: number; auto: boolean };

/** One level of a ladder master: the original (copy remux) or a pre-made version. */
export interface QualityLevel {
  height: number;
  bitrateKbps: number;
  original: boolean;
  /** Which of the plan's levels it is (`PlanLevel.id`). */
  id?: string;
}

/** One subtitle track to draw: how, and where its file(s) are (signed engine addresses). */
export interface SubtitleSpec {
  format: SubFormat;
  /** Address of the track file for `at` ms (WebVTT may be a part around the playhead). */
  url: (atMs: number) => string;
  fontUrls: string[];
}

export interface PlaybackEngine {
  readonly path: PlayPath;
  /** Starts the picture at `startS`. Resolves when the source is attached. */
  /** `lineKbps` = the measured line speed; hls.js starts its first level from it instead of a test download. */
  load(url: string, startS: number, lineKbps?: number): Promise<void>;
  play(): Promise<void>;
  pause(): void;
  seek(seconds: number): void;
  readonly currentTime: number;
  readonly duration: number;
  /**
   * Switches the subtitle without reloading the video; `null` = off. Rejects when this renderer cannot run,
   * so the caller can try another one.
   */
  setSubtitle(spec: SubtitleSpec | null): Promise<void>;
  /** The playhead moved. */
  tick(): void;
  /** Picks a ladder level by index; -1 = automatic (the player's own ABR). No-op without a ladder. */
  setQuality(level: number): void;
  on(listener: (e: EngineEvent) => void): () => void;
  /** Lets go of the title (silent, nothing loaded); `load` may follow. */
  unload(): void;
  destroy(): void;
}
