import { describe, expect, it } from 'vitest';
import { BEFORE, dayStart, daysAhead, daysAway, dayWindow, halfHours, cellBox, clockTime, favouritesFirst, guideWindow, hourMarks, nowLeft, onAir, progress } from './livetv-guide';
import type { LiveProgram } from './api/livetv';

const H = 3_600_000;
const M = 60_000;
const prog = (startMs: number, endMs: number, extra: Partial<LiveProgram> = {}): LiveProgram => ({ id: 'p', channelId: 'c', title: 'Show', startMs, endMs, kind: 'other', ...extra });

describe('guide window', () => {
  it('starts at the current half hour and lasts six hours', () => {
    const now = 10 * H + 47 * M;
    const w = guideWindow(now);
    expect(w.from).toBe(10 * H + 30 * M);
    expect(w.to - w.from).toBe(6 * H);
  });
  it('keeps a time exactly on the half hour', () => {
    expect(guideWindow(9 * H).from).toBe(9 * H);
  });
});

describe('cell box', () => {
  const from = 10 * H;
  const to = 16 * H;
  it('places a programme by minutes', () => {
    expect(cellBox(prog(11 * H, 12 * H), from, to)).toEqual({ left: 240, width: 240, cutStart: false, cutEnd: false });
  });
  it('clips a programme that began before the window', () => {
    expect(cellBox(prog(9 * H, 10 * H + 30 * M), from, to)).toEqual({ left: 0, width: 120, cutStart: true, cutEnd: false });
  });
  it('clips a programme that ends after the window', () => {
    expect(cellBox(prog(15 * H + 30 * M, 17 * H), from, to)).toEqual({ left: 1320, width: 120, cutStart: false, cutEnd: true });
  });
  it('drops what lies outside or has no length', () => {
    expect(cellBox(prog(8 * H, 10 * H), from, to)).toBeNull();
    expect(cellBox(prog(16 * H, 17 * H), from, to)).toBeNull();
    expect(cellBox(prog(11 * H, 11 * H), from, to)).toBeNull();
  });
  it('never makes a cell narrower than two pixels', () => {
    expect(cellBox(prog(11 * H, 11 * H + 1000), from, to)?.width).toBe(2);
  });
});

describe('time bar and now line', () => {
  it('marks every full hour inside the window', () => {
    const marks = hourMarks(10 * H + 30 * M, 13 * H + 30 * M);
    expect(marks.map((m) => m.ms)).toEqual([11 * H, 12 * H, 13 * H]);
    expect(marks[0].left).toBe(120);
  });
  it('puts the now line inside the window only', () => {
    expect(nowLeft(10 * H + 45 * M, 10 * H + 30 * M, 16 * H + 30 * M)).toBe(60);
    expect(nowLeft(9 * H, 10 * H, 16 * H)).toBeNull();
    expect(nowLeft(16 * H, 10 * H, 16 * H)).toBeNull();
  });
});

describe('progress and air', () => {
  it('runs from 0 to 1', () => {
    const p = prog(10 * H, 11 * H);
    expect(progress(p, 9 * H)).toBe(0);
    expect(progress(p, 10 * H + 30 * M)).toBe(0.5);
    expect(progress(p, 12 * H)).toBe(1);
    expect(onAir(p, 10 * H)).toBe(true);
    expect(onAir(p, 11 * H)).toBe(false);
  });
  it('formats a clock time with two digits', () => {
    const d = new Date(2026, 0, 1, 7, 5).getTime();
    expect(clockTime(d)).toBe('07:05');
  });
});

describe('channels', () => {
  it('puts favourites first and keeps the order otherwise', () => {
    const list = [
      { n: 1, favorite: false },
      { n: 2, favorite: true },
      { n: 3, favorite: false },
      { n: 4, favorite: true }
    ];
    expect(favouritesFirst(list).map((c) => c.n)).toEqual([2, 4, 1, 3]);
  });
});

describe('days', () => {
  const at = (day: number, h: number, m = 0) => new Date(2026, 0, day, h, m).getTime();
  it('today goes on across midnight', () => {
    const now = at(10, 20, 14);
    const w = dayWindow(0, now);
    expect(w).toEqual({ from: at(10, 20, 14 - BEFORE), to: at(11, 8, 10) });
    // A film from before midnight to after it is one cell, not two.
    expect(cellBox(prog(at(10, 23, 30), at(11, 1, 15)), w.from, w.to, 1)).toEqual({ left: 200, width: 105, cutStart: false, cutEnd: false });
  });
  it('another day is shown from midnight to midnight, what crosses it is cut', () => {
    const day = dayStart(at(10, 20, 14), 1);
    const w = dayWindow(day, at(10, 20, 14));
    expect(w).toEqual({ from: at(11, 0), to: at(12, 0) });
    expect(cellBox(prog(at(10, 23, 30), at(11, 1, 15)), w.from, w.to, 1)).toEqual({ left: 0, width: 75, cutStart: true, cutEnd: false });
  });
  it('counts days by the calendar, not by 24 hours', () => {
    expect(daysAway(at(11, 0, 5), at(10, 23, 55))).toBe(1);
    expect(daysAway(at(10, 0, 0), at(10, 23, 55))).toBe(0);
    expect(daysAhead(at(12, 6), at(10, 20))).toEqual([at(11, 0), at(12, 0)]);
    expect(daysAhead(undefined, at(10, 20))).toEqual([]);
    expect(daysAhead(at(30, 0), at(10, 20))).toHaveLength(6);
  });
  it('marks the half hours, but none under the current time', () => {
    expect(halfHours(at(10, 20, 10), at(10, 21, 40)).map((m) => m.at)).toEqual([20, 50, 80]);
    expect(halfHours(at(10, 20, 25), at(10, 21, 40), 10).map((m) => m.at)).toEqual([35, 65]);
  });
});
