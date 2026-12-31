import { describe, expect, it } from 'vitest';
import { cardState, cardWindow, countdownDone, endAction } from './next';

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
  it('comes with the credits when they run to the end of the file', () => {
    const outro = (startMs: number, endMs: number) => [{ kind: 'outro' as const, startMs, endMs }];
    expect(cardWindow(1500, outro(1_410_000, 1_500_000))).toBe(90);
    expect(cardWindow(1500, outro(1_485_000, 1_499_000))).toBe(30);
    // A scene follows, nothing is known, or the length is not known yet.
    expect(cardWindow(1500, outro(1_300_000, 1_400_000))).toBe(30);
    expect(cardWindow(1500, undefined)).toBe(30);
    expect(cardWindow(0, outro(1_410_000, 1_500_000))).toBe(30);
    // The marks belong to a longer version, or one is far from the end and wrong.
    expect(cardWindow(1200, outro(1_410_000, 1_500_000))).toBe(30);
    expect(cardWindow(1500, outro(700_000, 1_500_000))).toBe(30);
    expect(cardState({ ...o, timeS: 1409, windowS: 90 }).kind).toBe('hidden');
    expect(cardState({ ...o, timeS: 1411, windowS: 90 }).kind).toBe('shown');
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
});
