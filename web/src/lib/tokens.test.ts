import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The radii and heights of the Mac app (SwiftlyCorner, WideMetric), in its points.
// A wide window draws them at 0.88, a phone at 1.
const css = readFileSync(new URL('./tokens.generated.css', import.meta.url), 'utf8');
const [wide, rest] = css.split('@media (max-width: 759px)');
const [phone, full] = rest.split('/* What covers a wide window');
const at = (part: string, name: string) => Number(new RegExp(`--${name}: ([\\d.]+)px;`).exec(part)?.[1]);

const POINTS: Record<string, [string, number, number]> = {
  'poster, landscape picture, button, toast': ['r-l', 16, 16],
  'row of a list, a menu, the side bar': ['r-row', 16, 16],
  'small picture, badge': ['r-s', 8, 8],
  field: ['r-f', 22, 22],
  'menu, group of the settings, bar at the bottom': ['r-area', 24, 24],
  'switch Player/Music, outside': ['r-track', 16, 16],
  'switch Player/Music, inside': ['r-thumb', 13, 13],
  sheet: ['r-sheet', 24, 38],
  'choice between a few words, outside': ['r-seg', 10, 10],
  'choice between a few words, inside': ['r-seg-in', 9, 9],
  chip: ['h-chip', 32, 32],
  button: ['h-btn', 44, 44],
  'top row': ['h-top', 48, 44],
  'edge of the page': ['page-x', 16, 20]
};

describe('the steps of the Mac app', () => {
  for (const [what, [name, w, p]] of Object.entries(POINTS))
    it(what, () => {
      expect(at(wide, name)).toBeCloseTo(w * 0.88, 2);
      expect(at(phone, name)).toBe(p);
      expect(at(full, name)).toBe(w);
    });
  it('every point step is one number in two sizes', () => {
    const names = [...wide.matchAll(/--p-(\d+): ([\d.]+)px/g)];
    expect(names.length).toBeGreaterThan(80);
    for (const [, n, v] of names) {
      expect(Number(v)).toBeCloseTo(Number(n) * 0.88, 2);
      expect(at(phone, `p-${n}`)).toBe(Number(n));
    }
  });
});
