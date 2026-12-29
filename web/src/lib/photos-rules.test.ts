import { describe, expect, it } from 'vitest';
import { camera, clampPan, exposure, groupByMonth, justify, lensLine, place, rowsHeight, zoomAround } from './photos-rules';
import type { Item } from './api/types';

const ph = (id: string, at: number | undefined, w = 300, h = 200, modifiedAt = 0): Item =>
  ({ id, libraryId: 'l', kind: 'photo', title: id, sortTitle: id, addedAt: 0, modifiedAt, rev: 1, files: [], premiereAt: at, image: { tag: 't', width: w, height: h } }) as Item;

describe('groupByMonth', () => {
  it('cuts by month, newest first, and falls back to the file date', () => {
    const m = groupByMonth([ph('a', Date.UTC(2021, 5, 5)), ph('b', Date.UTC(2021, 5, 20)), ph('c', Date.UTC(2020, 11, 31, 23)), ph('d', undefined, 1, 1, Date.UTC(2022, 0, 2))]);
    expect(m.map((x) => x.key)).toEqual(['2022-01', '2021-06', '2020-12']);
    expect(m[1].items.map((i) => i.id)).toEqual(['b', 'a']);
  });
  it('is empty for nothing', () => expect(groupByMonth([])).toEqual([]));
});

describe('justify', () => {
  const items = Array.from({ length: 10 }, (_, n) => ph(`p${n}`, n));
  it('fills every row but the last exactly', () => {
    const rows = justify(items, 600, 200, 4);
    expect(rows.length).toBeGreaterThan(1);
    for (const r of rows.slice(0, -1)) expect(r.cells.reduce((a, c) => a + c.w, 0) + 4 * (r.cells.length - 1)).toBeCloseTo(600, 3);
    expect(rows[rows.length - 1].h).toBeLessThanOrEqual(200);
  });
  it('keeps one photo at the target height, never huge', () => {
    const [r] = justify([ph('x', 1)], 1000, 200, 4);
    expect(r.h).toBe(200);
  });
  it('has no rows without a width', () => expect(justify(items, 0, 200, 4)).toEqual([]));
  it('adds the gaps to the height', () => expect(rowsHeight([{ cells: [], h: 10 }, { cells: [], h: 20 }], 4)).toBe(34));
});

describe('info lines', () => {
  it('writes exposure, place and camera', () => {
    expect(exposure(0.004)).toBe('1/250 s');
    expect(exposure(2)).toBe('2 s');
    expect(place(-33.5, 151.25, (n) => String(n))).toBe('33.5° S, 151.25° E');
    expect(camera({ id: 'x', title: 'x', cameraMake: 'Apple', cameraModel: 'Apple iPhone 14' })).toBe('Apple iPhone 14');
    expect(camera({ id: 'x', title: 'x', cameraMake: 'Acme', cameraModel: 'X1' })).toBe('Acme X1');
    expect(lensLine({ id: 'x', title: 'x', focalLength: 35, aperture: 1.8, exposureTime: 0.004, iso: 200 })).toBe('35 mm · f/1.8 · 1/250 s · ISO 200');
  });
});

describe('zoom', () => {
  it('keeps the point under the pointer', () => {
    const z = zoomAround(0, 0, 1, 2, 100, 50);
    expect(z).toEqual({ tx: -100, ty: -50 });
  });
  it('clamps the pan to the picture', () => {
    expect(clampPan(900, -900, 2, 400, 300)).toEqual({ tx: 200, ty: -150 });
    expect(clampPan(50, 50, 1, 400, 300)).toEqual({ tx: 0, ty: 0 });
  });
});
