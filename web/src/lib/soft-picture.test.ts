import { describe, expect, it } from 'vitest';
import { soften, SOFT } from './soft-picture';

const { width: w, height: h, reach } = SOFT;
const field = (at: (x: number, y: number) => number) => Uint8ClampedArray.from({ length: w * h * 4 }, (_, i) => (i % 4 === 3 ? 255 : at(Math.floor(i / 4) % w, Math.floor(i / 4 / w))));

describe('a soft picture', () => {
  it('leaves one colour as it is, right up to the edges', () => {
    expect(new Set(soften(field(() => 120), w, h, reach))).toEqual(new Set([120, 255]));
  });
  it('has no edge left: neighbours are nearly alike', () => {
    const s = soften(field((x, y) => ((x >> 3) + (y >> 3)) % 2 ? 255 : 0), w, h, reach);
    for (let y = 0; y < h; y++) for (let x = 1; x < w; x++) expect(Math.abs(s[(y * w + x) * 4] - s[(y * w + x - 1) * 4])).toBeLessThan(12);
  });
  it('keeps where it is light', () => {
    const s = soften(field((x) => (x < w / 2 ? 0 : 200)), w, h, reach);
    expect(s[(18 * w + 2) * 4]).toBeLessThan(10);
    expect(s[(18 * w + w - 3) * 4]).toBeGreaterThan(190);
  });
});
