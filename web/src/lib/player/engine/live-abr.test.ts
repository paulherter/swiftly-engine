import Hls from 'hls.js';
import { describe, expect, it } from 'vitest';
import { EncoderPace, liveAbr } from './live-abr';

// The parts that are changed are hidden in hls.js' typings: a new version must still have them.
describe("hls.js' controller", () => {
  it('still has what is changed in it', () => {
    const own = (Hls.DefaultConfig.abrController as unknown as { prototype: Record<string, unknown> }).prototype;
    for (const k of ['onFragLoading', 'onFragLoaded', 'getTimeToLoadFrag', 'clearTimer']) expect(typeof own[k], k).toBe('function');
    const changed = (liveAbr(Hls) as unknown as { prototype: { getTimeToLoadFrag(a: number, b: number, c: number): number } }).prototype;
    expect(changed.getTimeToLoadFrag(1.5, 8_000_000, 24_000_000)).toBe(3);
  });
});

describe('a server that is too slow for a level', () => {
  const p = { level: 4, durationS: 3, aheadS: 2, tookMs: 3100 };
  it('is known by three pieces in a row, without the one the encoder starts with', () => {
    const e = new EncoderPace();
    expect([5000, 3100, 3200, 3000].map((waitMs, i) => e.note({ ...p, sn: 10 + i, waitMs }))).toEqual([false, false, false, true]);
  });
  it('is not one that starts, is jumped in, or has plenty loaded', () => {
    const e = new EncoderPace();
    expect([10, 40, 80, 120].map((sn) => e.note({ ...p, sn, waitMs: 4000 }))).toEqual([false, false, false, false]);
    const calm = new EncoderPace();
    expect([1, 2, 3, 4, 5].map((sn) => calm.note({ ...p, sn, waitMs: 3000, aheadS: 14 }))).toEqual([false, false, false, false, false]);
    const line = new EncoderPace();
    expect([1, 2, 3, 4, 5].map((sn) => line.note({ ...p, sn, waitMs: 40, tookMs: 5000 }))).not.toContain(true); // the line, not the server
    const once = new EncoderPace();
    expect([3000, 3000, 3000, 400, 3000, 3000].map((waitMs, sn) => once.note({ ...p, sn, waitMs }))).not.toContain(true);
  });
});
