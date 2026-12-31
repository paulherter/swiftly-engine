// The next-episode card of the desktop player (`player_card.rs`): shown from the start of credits that run to the end of the
// file, at the latest in the last WINDOW seconds; counts down COUNTDOWN seconds, then starts the next one. The X keeps the credits (no card until another title).

import type { PlanSegment } from '../api/types';
import { CREDITS_TOLERANCE_S } from './skip';

export const WINDOW_S = 30;
export const COUNTDOWN_S = 7;

/** Credits begin in the last part of a film: a mark further ahead is a wrong one. The server marks a title as seen by the same rule (`credits_from` in `play.rs`). */
export const CREDITS_FROM = 0.8;

export type CardState = { kind: 'hidden' } | { kind: 'shown'; secondsLeft: number; share: number; /** false = the user turned auto play off: the card waits for a click, no countdown */ auto: boolean };

/** How many seconds before the end the card comes. */
export function cardWindow(durationS: number, segments: readonly PlanSegment[] | undefined): number {
  const credits = segments?.find((s) => s.kind === 'outro' && Math.abs(s.endMs / 1000 - durationS) <= CREDITS_TOLERANCE_S && s.startMs / 1000 >= durationS * CREDITS_FROM);
  return credits ? Math.max(WINDOW_S, durationS - credits.startMs / 1000) : WINDOW_S;
}

/** The card for the position `timeS` of a film `durationS` long, `since` = seconds the card has been up. */
export function cardState(o: { timeS: number; durationS: number; hasNext: boolean; dismissed: boolean; since: number; /** `EnableNextEpisodeAutoPlay` of the user; default on */ auto?: boolean; /** `cardWindow` */ windowS?: number }): CardState {
  if (!o.hasNext || o.dismissed || o.durationS <= 0) return { kind: 'hidden' };
  const left = o.durationS - o.timeS;
  if (left > (o.windowS ?? WINDOW_S) || left < 0) return { kind: 'hidden' };
  const auto = o.auto ?? true;
  if (!auto) return { kind: 'shown', secondsLeft: 0, share: 0, auto };
  const share = Math.min(1, Math.max(0, o.since / COUNTDOWN_S));
  return { kind: 'shown', secondsLeft: Math.max(0, Math.ceil(COUNTDOWN_S - o.since)), share, auto };
}

/** The countdown ran out: the next episode starts. */
export const countdownDone = (since: number): boolean => since >= COUNTDOWN_S;

/** What the end of the film does: start the next one (auto play on, card not cancelled) or stay and report the stop. */
export function endAction(o: { hasNext: boolean; dismissed: boolean; auto: boolean }): 'next' | 'stay' {
  return o.hasNext && !o.dismissed && o.auto ? 'next' : 'stay';
}
