import { describe, expect, it } from 'vitest';
import type { PlanLevel } from '../api/types';
import { choiceOf, chosen, levelId, levelRow, readFollow, startLevel, writeFollow } from './levels';

const level = (id: string, kind: PlanLevel['kind'], name: string, bitrateKbps: number): PlanLevel => ({ id, kind, name, bitrateKbps });
const four = level('file:a', 'original', '4K', 40_000);
const full = level('file:b', 'file', '1080p', 9000);
const small = level('prepared:720', 'prepared', '720p', 2128);
const live = level('live:1000', 'live', '480p', 1000);
const all = [four, full, small, live];

describe('the levels of a film', () => {
  it('knows a level by its address', () => {
    expect(levelId('http://x/swiftly/v1/play/1/levels/abc/main.m3u8?sig=s&audio=1')).toBe('file:abc');
    expect(levelId('/swiftly/v1/play/1/optimized/720p/index.m3u8?sig=s')).toBe('prepared:720');
    expect(levelId('/swiftly/v1/play/1/transcode/main.m3u8?sig=s&maxKbps=4000')).toBe('live:4000');
    expect(levelId('/swiftly/v1/play/1/levels/master.m3u8?sig=s')).toBeUndefined();
  });
  it('a choice is found again in the next film', () => {
    for (const l of all) expect(chosen(all, choiceOf(l))).toBe(l);
    expect(chosen(all, undefined)).toBeUndefined();
    // 1080p was chosen and there is only 4K and 720p: the smaller one.
    expect(chosen([four, small], -1080)).toBe(small);
    // A step of 4 Mbit/s: the file that fits goes before converting.
    expect(chosen(all, 4000)).toBe(small);
    expect(chosen([small, live], 0)).toBeUndefined();
  });
  it('starts on what the line carries', () => {
    expect(startLevel(all, 50_000)).toBe(four);
    expect(startLevel(all, 20_000)).toBe(full);
    expect(startLevel(all, undefined)).toBe(small);
    expect(startLevel(all, 500)).toBe(live);
  });
  it('names them, two of one size with their rate', () => {
    expect(levelRow(full, all)).toEqual({ label: '1080p', detail: undefined });
    expect(levelRow(full, [...all, level('prepared:1080', 'prepared', '1080p', 8128)])).toEqual({ label: '1080p', detail: '9 Mbps' });
    expect(levelRow(live, all)).toEqual({ label: '1 Mbps' });
  });
  it('remembers only that it is off', () => {
    const m = new Map<string, string>();
    const s = { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
    expect(readFollow(s)).toBe(true);
    writeFollow(false, s);
    expect(readFollow(s)).toBe(false);
    writeFollow(true, s);
    expect(m.size).toBe(0);
  });
});
