import { describe, expect, it } from 'vitest';
import type { PlanPart } from '#lib/api/types';
import { partAfter, partAt, partBase, wholeMs } from './parts';

const parts: PlanPart[] = [
  { fileId: 'a', partNo: 1, durationMs: 60_000, offsetMs: 0 },
  { fileId: 'b', partNo: 2, durationMs: 50_000, offsetMs: 60_000 },
  { fileId: 'c', partNo: 3, durationMs: 40_000, offsetMs: 110_000 }
];

describe('a film in parts', () => {
  it('is as long as all parts together', () => {
    expect(wholeMs(parts)).toBe(150_000);
    expect(wholeMs([])).toBe(0);
    expect(wholeMs([parts[0], { ...parts[1], durationMs: 0 }])).toBe(0);
  });
  it('knows which file holds a place', () => {
    expect(partAt(parts, 0)).toEqual({ fileId: 'a', atMs: 0 });
    expect(partAt(parts, 59_999)).toEqual({ fileId: 'a', atMs: 59_999 });
    expect(partAt(parts, 60_000)).toEqual({ fileId: 'b', atMs: 0 });
    expect(partAt(parts, 125_000)).toEqual({ fileId: 'c', atMs: 15_000 });
    expect(partAt(parts, 900_000)?.fileId).toBe('c');
    expect(partAt([], 5)).toBeNull();
  });
  it('never passes a part of unknown length', () => {
    const open = [{ ...parts[0], durationMs: 0 }, { ...parts[1], offsetMs: 0 }];
    expect(partAt(open, 30_000)).toEqual({ fileId: 'a', atMs: 30_000 });
  });
  it('goes on with the next part and stops after the last', () => {
    expect(partAfter(parts, 'a')?.fileId).toBe('b');
    expect(partAfter(parts, 'c')).toBeUndefined();
    expect(partAfter([], 'a')).toBeUndefined();
    expect(partAfter(parts, undefined)).toBeUndefined();
  });
  it('adds the place in the file to its start', () => {
    expect(partBase(parts, 'b')).toBe(60_000);
    expect(partBase([], 'x')).toBe(0);
  });
});
