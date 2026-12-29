// The next-episode card of the desktop player (`player_card.rs`): shown in the last WINDOW seconds, counts down COUNTDOWN
// seconds, then starts the next one. The X keeps the credits (no card until another title).

export const WINDOW_S = 30;
export const COUNTDOWN_S = 7;

export type CardState = { kind: 'hidden' } | { kind: 'shown'; secondsLeft: number; share: number; /** false = the user turned auto play off: the card waits for a click, no countdown */ auto: boolean };

/** The card for the position `timeS` of a film `durationS` long, `since` = seconds the card has been up. */
export function cardState(o: { timeS: number; durationS: number; hasNext: boolean; dismissed: boolean; since: number; /** `EnableNextEpisodeAutoPlay` of the user; default on */ auto?: boolean }): CardState {
  if (!o.hasNext || o.dismissed || o.durationS <= 0) return { kind: 'hidden' };
  const left = o.durationS - o.timeS;
  if (left > WINDOW_S || left < 0) return { kind: 'hidden' };
  const auto = o.auto ?? true;
  if (!auto) return { kind: 'shown', secondsLeft: 0, share: 0, auto };
  const share = Math.min(1, Math.max(0, o.since / COUNTDOWN_S));
  return { kind: 'shown', secondsLeft: Math.max(0, Math.ceil(COUNTDOWN_S - o.since)), share, auto };
}

/** The episode after `currentId` in an ordered list of the season's episodes. */
export function nextOf<T extends { id: string }>(ordered: T[], currentId: string): T | undefined {
  const at = ordered.findIndex((e) => e.id === currentId);
  return at >= 0 ? ordered[at + 1] : undefined;
}

/** The countdown ran out: the next episode starts. */
export const countdownDone = (since: number): boolean => since >= COUNTDOWN_S;

/** What the end of the film does: start the next one (auto play on, card not cancelled) or stay and report the stop. */
export function endAction(o: { hasNext: boolean; dismissed: boolean; auto: boolean }): 'next' | 'stay' {
  return o.hasNext && !o.dismissed && o.auto ? 'next' : 'stay';
}
