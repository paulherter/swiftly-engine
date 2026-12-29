// The change from one song to the next: plain rules and the timer that fires it. No audio element in here (the player owns those),
// so the rules run in tests with fake timers.
import type { TrackRow } from './api/music';

/** none: nothing follows. gapless: the next song starts at once, no fade. crossfade: the two overlap while one fades out and the other in. */
export type HandoverKind = 'none' | 'gapless' | 'crossfade';

/** Where the preloaded next song stands (part of the player's one state machine). */
export type HandoverState = 'none' | 'preparing' | 'ready' | 'switching';

export const CROSSFADE_CHOICES = [0, 2, 3, 4, 5, 6, 8, 10, 12] as const;
/** The next song starts this long before the end of the running one: `play()` needs a moment before sound comes out. */
export const GAPLESS_LEAD_SEC = 0.12;
const MIN_FADE_SEC = 2;
export const MAX_FADE_SEC = 12;

/** A stored or typed value to a fade length: 0 (off) or 2 to 12 whole seconds. */
export function cleanFade(v: unknown): number {
  const n = Math.round(Number(v));
  if (!Number.isFinite(n) || n < MIN_FADE_SEC) return 0;
  return Math.min(MAX_FADE_SEC, n);
}

/** Songs of one album run into each other without a pause and without a fade (live albums, classical). */
export function sameAlbum(a: TrackRow | undefined, b: TrackRow | undefined): boolean {
  return !!a?.album?.id && a.album.id === b?.album?.id;
}

/** How `now` hands over to `next`: an album goes on gapless; any other pair fades when a fade is set, else it is gapless too. */
export function handoverKind(now: TrackRow | undefined, next: TrackRow | undefined, fadeSec: number): HandoverKind {
  if (!now || !next) return 'none';
  if (sameAlbum(now, next)) return 'gapless';
  return cleanFade(fadeSec) > 0 ? 'crossfade' : 'gapless';
}

/** The fade that fits: never longer than half of either song (a 3 s jingle does not fade for 12 s). */
export function fadeFor(fadeSec: number, nowSec: number, nextSec: number | undefined): number {
  const cap = Math.min(nowSec, nextSec && nextSec > 0 ? nextSec : nowSec) / 2;
  return Math.max(0, Math.min(cleanFade(fadeSec), cap));
}

/** Second of the running song at which the next one starts. */
export function startAtSec(kind: HandoverKind, durationSec: number, fadeSec: number): number {
  if (kind === 'none' || !Number.isFinite(durationSec) || durationSec <= 0) return Infinity;
  return Math.max(0, durationSec - (kind === 'crossfade' ? fadeSec : GAPLESS_LEAD_SEC));
}

/** Equal-power fade curves (the sum of the two stays level): out goes 1 to 0, in goes 0 to 1. */
export function fadeCurves(steps = 64): { out: Float32Array; in: Float32Array } {
  const out = new Float32Array(steps);
  const inn = new Float32Array(steps);
  for (let i = 0; i < steps; i++) {
    const x = i / (steps - 1);
    out[i] = Math.cos((x * Math.PI) / 2);
    inn[i] = Math.sin((x * Math.PI) / 2);
  }
  return { out, in: inn };
}

/** Fires once per song when the play position reaches the start point; every `update` (time update, seek, new fade setting) re-times it. */
export class HandoverScheduler {
  private timer: ReturnType<typeof setTimeout> | undefined;
  private done = false;
  constructor(private readonly fire: () => void) {}

  update(o: { kind: HandoverKind; durationSec: number; currentSec: number; fadeSec: number; rate?: number }): void {
    clearTimeout(this.timer);
    this.timer = undefined;
    if (this.done) return;
    const at = startAtSec(o.kind, o.durationSec, o.fadeSec);
    if (!Number.isFinite(at)) return;
    const wait = ((at - o.currentSec) / (o.rate && o.rate > 0 ? o.rate : 1)) * 1000;
    if (wait <= 0) return this.go();
    this.timer = setTimeout(() => this.go(), wait);
  }
  private go(): void {
    this.done = true;
    this.timer = undefined;
    this.fire();
  }
  /** A new song runs: the scheduler is armed again. */
  reset(): void {
    clearTimeout(this.timer);
    this.timer = undefined;
    this.done = false;
  }
}
