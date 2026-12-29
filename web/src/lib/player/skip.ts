// The skip button of the desktop player ("Intro überspringen", `Sections.swift` SectionLogic.offering + `OfferingLayer`):
// which marked section of `plan.segments` offers a skip at this position, and how long the pill stays up on its own.
// The server marks the sections; this only decides what to show, like the Player does.
import type { PlanSegment } from '../api/types';

/** Sections shorter than this get no button. */
export const MIN_LENGTH_S = 3;
/** Shortly before the end of a section it is no longer offered. */
export const MIN_REMAINING_S = 1.5;
/** An outro that reaches this close to the end of the file belongs to the next-episode card, not to a skip. */
export const CREDITS_TOLERANCE_S = 2;
/** The pill stays up this long (play time) from the start of the section; after that only with the controls. */
export const BUTTON_DURATION_S = 6;

export type SkipOffer = { to: number; kind: PlanSegment['kind']; label: string; key: string };

const LABEL: Record<PlanSegment['kind'], string> = {
  intro: 'Intro überspringen',
  recap: 'Rückblick überspringen',
  preview: 'Vorschau überspringen',
  commercial: 'Werbung überspringen',
  outro: 'Abspann überspringen',
  unknown: 'Überspringen'
};

/** The offer at `posMs` (`durationMs` 0 = unknown), or null. `to` is the second to jump to. */
export function skipOffer(posMs: number, durationMs: number, segments: readonly PlanSegment[] | undefined): SkipOffer | null {
  for (const s of segments ?? []) {
    if (s.kind === 'unknown' || !(s.endMs - s.startMs >= MIN_LENGTH_S * 1000)) continue;
    if (posMs < s.startMs || posMs >= s.endMs) continue;
    if ((s.endMs - posMs) / 1000 <= MIN_REMAINING_S) continue;
    if (s.kind === 'outro' && (durationMs <= 0 || s.endMs >= durationMs - CREDITS_TOLERANCE_S * 1000)) continue;
    return { to: s.endMs / 1000, kind: s.kind, label: LABEL[s.kind] ?? LABEL.unknown, key: `${s.kind}:${s.startMs}` };
  }
  return null;
}

/** How long the current offer has been shown (play time). */
export type SkipClock = { key: string; run: number };
export const skipClockIdle: SkipClock = { key: '', run: 0 };

/** One tick: a new offer starts the clock over, time only counts while playing; no offer clears it. */
export function skipStep(c: SkipClock, offer: SkipOffer | null, elapsedS: number, playing: boolean): SkipClock {
  if (!offer) return c.key === '' ? c : skipClockIdle;
  if (offer.key !== c.key) return { key: offer.key, run: 0 };
  return playing ? { key: c.key, run: c.run + Math.max(0, elapsedS) } : c;
}

/** Is the pill drawn: for its first seconds, or whenever the controls are up. */
export const skipShown = (offer: SkipOffer | null, c: SkipClock, controls: boolean): boolean => !!offer && (controls || c.run < BUTTON_DURATION_S);

/** The second a click on the pill jumps to (read it before the position moves: the offer goes away with it). */
export const skipTarget = (offer: SkipOffer | null): number | null => (offer ? offer.to : null);
