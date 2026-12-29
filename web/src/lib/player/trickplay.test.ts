import { describe, expect, it } from 'vitest';
import type { PlanTrickplay } from '../api/types';
import { clampTip, sheetPath, tileAt, usable } from './trickplay';

const tp: PlanTrickplay = { width: 320, height: 180, tileWidth: 10, tileHeight: 10, thumbnailCount: 250, intervalMs: 10_000, urlTemplate: '/Videos/x/trickplay/320/{index}.jpg?MediaSourceId=f' };

describe('trickplay tiles', () => {
  it('finds the tile of a time', () => {
    expect(tileAt(tp, 0)).toEqual({ sheet: 0, x: 0, y: 0 });
    expect(tileAt(tp, 25_000)).toEqual({ sheet: 0, x: 640, y: 0 });
    expect(tileAt(tp, 120_000)).toEqual({ sheet: 0, x: 640, y: 180 });
    expect(tileAt(tp, 1_000_000)).toEqual({ sheet: 1, x: 0, y: 0 });
  });
  it('the last tile is the floor for the end and for odd times', () => {
    expect(tileAt(tp, 99_999_999)).toEqual({ sheet: 2, x: 2880, y: 720 });
    expect(tileAt(tp, -5)).toEqual({ sheet: 0, x: 0, y: 0 });
  });
  it('builds the sheet address', () => expect(sheetPath(tp, 2)).toBe('/Videos/x/trickplay/320/2.jpg?MediaSourceId=f'));
  it('is hidden when the plan has none or a broken one', () => {
    expect(usable(undefined)).toBe(false);
    expect(usable({ ...tp, thumbnailCount: 0 })).toBe(false);
    expect(usable({ ...tp, urlTemplate: '/x.jpg' })).toBe(false);
    expect(usable(tp)).toBe(true);
  });
  it('keeps the tip inside the bar', () => {
    expect(clampTip(5, 160, 600)).toBe(80);
    expect(clampTip(300, 160, 600)).toBe(300);
    expect(clampTip(599, 160, 600)).toBe(520);
    expect(clampTip(10, 160, 100)).toBe(50);
  });
});
