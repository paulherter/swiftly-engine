import { describe, expect, it } from 'vitest';
import { skipOffer, skipTarget } from './skip';

// The page derives the offer from the playing position; the click moves that position first.
describe('skip click', () => {
  it('reads the target before the position moves (the derived offer is gone afterwards)', () => {
    let time = $state(53_000);
    const segments = [{ kind: 'intro' as const, startMs: 52_200, endMs: 70_700 }];
    const offer = $derived(skipOffer(time, 1_440_000, segments));
    const to = skipTarget(offer);
    time = (to ?? 0) * 1000;
    expect(offer).toBeNull();
    expect(to).toBe(70.7);
    expect(skipTarget(null)).toBeNull();
  });
});
