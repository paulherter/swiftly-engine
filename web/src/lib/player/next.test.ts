import { describe, expect, it } from 'vitest';
import { cardState, countdownDone, endAction, nextOf } from './next';

const o = { timeS: 100, durationS: 1500, hasNext: true, dismissed: false, since: 0 };
describe('next episode card', () => {
  it('stays hidden far from the end, without a next one, or after the X', () => {
    expect(cardState(o).kind).toBe('hidden');
    expect(cardState({ ...o, timeS: 1480, hasNext: false }).kind).toBe('hidden');
    expect(cardState({ ...o, timeS: 1480, dismissed: true }).kind).toBe('hidden');
  });
  it('counts down from 7 in the last 30 seconds', () => {
    expect(cardState({ ...o, timeS: 1480, since: 0 })).toEqual({ kind: 'shown', secondsLeft: 7, share: 0, auto: true });
    expect(cardState({ ...o, timeS: 1490, since: 3.5 })).toEqual({ kind: 'shown', secondsLeft: 4, share: 0.5, auto: true });
    expect(cardState({ ...o, timeS: 1495, since: 9 })).toMatchObject({ secondsLeft: 0, share: 1 });
  });
  it('waits for a click when auto play is off', () => {
    expect(cardState({ ...o, timeS: 1490, since: 5, auto: false })).toEqual({ kind: 'shown', secondsLeft: 0, share: 0, auto: false });
  });
  it('the countdown ends after 7 seconds', () => {
    expect(countdownDone(6.75)).toBe(false);
    expect(countdownDone(7)).toBe(true);
  });
  it('the end starts the next one only with auto play on and the card not cancelled', () => {
    const e = { hasNext: true, dismissed: false, auto: true };
    expect(endAction(e)).toBe('next');
    expect(endAction({ ...e, auto: false })).toBe('stay');
    expect(endAction({ ...e, dismissed: true })).toBe('stay');
    expect(endAction({ ...e, hasNext: false })).toBe('stay');
  });
  it('finds the next episode', () => {
    expect(nextOf([{ id: 'a' }, { id: 'b' }], 'a')?.id).toBe('b');
    expect(nextOf([{ id: 'a' }], 'a')).toBeUndefined();
    expect(nextOf([{ id: 'a' }], 'zz')).toBeUndefined();
  });
});
