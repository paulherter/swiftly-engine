import { describe, expect, it } from 'vitest';
import { BUTTON_DURATION_S, skipClockIdle, skipOffer, skipShown, skipStep } from './skip';
import type { PlanSegment } from '../api/types';

const seg = (kind: PlanSegment['kind'], a: number, b: number): PlanSegment => ({ kind, startMs: a * 1000, endMs: b * 1000 });
const segs = [seg('intro', 30, 90), seg('recap', 0, 20), seg('outro', 1320, 1400), seg('unknown', 200, 260)];

describe('skip offer', () => {
  it('offers the intro with its end and label', () => {
    expect(skipOffer(40_000, 1_440_000, segs)).toMatchObject({ to: 90, kind: 'intro', label: 'Intro überspringen' });
    expect(skipOffer(5_000, 1_440_000, segs)).toMatchObject({ kind: 'recap', label: 'Rückblick überspringen' });
  });
  it('offers nothing outside, at the end of a section or for unknown kinds', () => {
    expect(skipOffer(25_000, 1_440_000, segs)).toBeNull();
    expect(skipOffer(89_000, 1_440_000, segs)).toBeNull();
    expect(skipOffer(230_000, 1_440_000, segs)).toBeNull();
    expect(skipOffer(10, 100, undefined)).toBeNull();
  });
  it('skips no section under 3 s', () => {
    expect(skipOffer(11_000, 100_000, [seg('intro', 10, 12)])).toBeNull();
  });
  it('an outro that reaches the end of the file is left to the next-episode card', () => {
    expect(skipOffer(1_330_000, 1_440_000, segs)?.kind).toBe('outro');
    expect(skipOffer(1_330_000, 1_400_000, segs)).toBeNull();
    expect(skipOffer(1_330_000, 0, segs)).toBeNull();
  });
});

describe('skip clock', () => {
  const offer = skipOffer(40_000, 1_440_000, segs);
  it('counts play time of one offer, restarts for the next, clears without one', () => {
    let c = skipStep(skipClockIdle, offer, 1, true);
    expect(c.run).toBe(0);
    c = skipStep(c, offer, 2, true);
    expect(c.run).toBe(2);
    c = skipStep(c, offer, 5, false);
    expect(c.run).toBe(2);
    expect(skipStep(c, skipOffer(5_000, 1_440_000, segs), 1, true).run).toBe(0);
    expect(skipStep(c, null, 1, true)).toBe(skipClockIdle);
  });
  it('shows for six seconds, then only with the controls', () => {
    const late = { key: offer!.key, run: BUTTON_DURATION_S };
    expect(skipShown(offer, { key: offer!.key, run: 5.9 }, false)).toBe(true);
    expect(skipShown(offer, late, false)).toBe(false);
    expect(skipShown(offer, late, true)).toBe(true);
    expect(skipShown(null, skipClockIdle, true)).toBe(false);
  });
});
