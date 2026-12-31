import { describe, expect, it } from 'vitest';
import { laid, placeOf, stretch, titleAt, WHOLE } from './long-grid';

const shape = { cols: 6, pitch: 320, gap: 20 };

describe('a long grid', () => {
  it('is built whole while it is short', () => {
    expect(stretch(WHOLE, shape, 0, 900)).toEqual({ from: 0, to: WHOLE, before: 0, after: 0 });
    expect(stretch(3, undefined, 0, 900)).toEqual({ from: 0, to: 3, before: 0, after: 0 });
  });
  it('is as high as all of its rows, wherever it is read', () => {
    for (const total of [201, 1999, 3001])
      for (let gone = -300; gone < 180_000; gone += 777) {
        const s = stretch(total, shape, gone, 900);
        const built = Math.ceil(s.to / 6) - s.from / 6;
        expect(s.before + built * 320 + s.after).toBe(Math.ceil(total / 6) * 320);
        expect(s.from % 6).toBe(0);
        expect(s.to - s.from).toBeLessThan(120);
      }
  });
  it('has more than a window ready above and below', () => {
    for (let gone = 3000; gone < 90_000; gone += 333) {
      const s = stretch(3000, shape, gone, 900);
      expect(s.before).toBeLessThanOrEqual(gone - 900);
      expect(placeOf(s.to - 1, shape) + 320).toBeGreaterThanOrEqual(gone + 1800);
    }
  });
  it('knows where a title lies and which one lies there', () => {
    expect(placeOf(13, shape)).toBe(640);
    expect(titleAt(700, 3000, shape)).toBe(12);
    expect(titleAt(-50, 3000, shape)).toBe(0);
    expect(titleAt(1e9, 3000, shape)).toBe(2994);
  });
  it('keeps the rows around the focus, and its height with them', () => {
    const total = 3001;
    for (const held of [0, 7, 1500, 3000])
      for (let gone = 0; gone < 160_000; gone += 1111) {
        const near = stretch(total, shape, gone, 900);
        const l = laid(near, total, shape, held);
        for (const n of [held, Math.max(0, held - 6), Math.min(total - 1, held + 6), near.from, near.to - 1]) expect(l.runs.some((r) => r.from <= n && n < r.to)).toBe(true);
        const rows = l.runs.reduce((n, r) => n + Math.ceil(r.to / 6) - r.from / 6, 0);
        expect(l.before + rows * 320 + (l.runs.length > 1 ? l.between + 20 : 0) + l.after).toBe(Math.ceil(total / 6) * 320);
        if (l.runs.length > 1) expect(l.between).toBeGreaterThan(0);
        expect(rows).toBeLessThan(24);
      }
    expect(laid(stretch(total, shape, 9000, 900), total, shape, -1).runs).toHaveLength(1);
  });
});
