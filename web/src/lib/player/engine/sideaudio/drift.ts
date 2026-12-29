// Keeps the side audio on the picture. Drift = how far the audio is AHEAD of the video (ms, negative = late).
// Small drift is nudged away by playing a little faster or slower; large drift is a resync (flush + decode from the
// video's position). The thresholds are fixed by the plan: nudge above 40 ms, resync above 200 ms.

export const NUDGE_MS = 40;
export const RESYNC_MS = 200;
/** Nudging stops again below this (hysteresis, so the ratio does not flutter at the threshold). */
export const SETTLED_MS = 15;
/** At most this far from real time: 0.5 % is inaudible. */
export const MAX_RATIO = 0.005;

export type DriftAction = { kind: 'ok' } | { kind: 'nudge'; ratio: number } | { kind: 'resync' };

export class DriftController {
  private nudging = false;

  /** `audioMs` and `videoMs` are positions in the file. Returns what to do now. */
  step(audioMs: number, videoMs: number): DriftAction {
    const drift = audioMs - videoMs;
    const abs = Math.abs(drift);
    if (abs > RESYNC_MS) {
      this.nudging = false;
      return { kind: 'resync' };
    }
    if (abs > NUDGE_MS || (this.nudging && abs > SETTLED_MS)) {
      this.nudging = true;
      // Audio ahead (drift > 0): play slower so the picture catches up; audio late: faster. Proportional, capped.
      const ratio = 1 - Math.max(-MAX_RATIO, Math.min(MAX_RATIO, drift / 20_000));
      return { kind: 'nudge', ratio };
    }
    this.nudging = false;
    return { kind: 'ok' };
  }
}
