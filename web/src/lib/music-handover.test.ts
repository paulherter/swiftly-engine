import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TrackRow } from './api/music';
import { cleanFade, fadeCurves, fadeFor, GAPLESS_LEAD_SEC, handoverKind, HandoverScheduler, sameAlbum, startAtSec } from './music-handover';

const tr = (id: string, album?: string): TrackRow => ({ id, title: id, album: album ? { id: album, name: album } : undefined, discNumber: 1, trackNumber: 1, isFavorite: false, played: false, playCount: 0 });

describe('handover rules', () => {
  it('a fade is off or 2 to 12 whole seconds', () => {
    expect([cleanFade(0), cleanFade(1), cleanFade(2), cleanFade(5.4), cleanFade(99), cleanFade('x'), cleanFade(null)]).toEqual([0, 0, 2, 5, 12, 0, 0]);
  });
  it('songs of one album are gapless, never faded, even with a fade set', () => {
    expect(sameAlbum(tr('a', 'L'), tr('b', 'L'))).toBe(true);
    expect(handoverKind(tr('a', 'L'), tr('b', 'L'), 8)).toBe('gapless');
  });
  it('another album fades when a fade is set, else it is gapless', () => {
    expect(handoverKind(tr('a', 'L'), tr('b', 'M'), 6)).toBe('crossfade');
    expect(handoverKind(tr('a', 'L'), tr('b', 'M'), 0)).toBe('gapless');
    expect(handoverKind(tr('a'), tr('b'), 6)).toBe('crossfade'); // singles without an album are not "one album"
  });
  it('nothing follows: no handover', () => {
    expect(handoverKind(tr('a', 'L'), undefined, 6)).toBe('none');
  });
  it('the fade never exceeds half of a short song', () => {
    expect(fadeFor(12, 180, 200)).toBe(12);
    expect(fadeFor(12, 10, 200)).toBe(5);
    expect(fadeFor(12, 200, 6)).toBe(3);
  });
  it('start points: gapless just before the end, crossfade one fade before it', () => {
    expect(startAtSec('gapless', 200, 0)).toBeCloseTo(200 - GAPLESS_LEAD_SEC);
    expect(startAtSec('crossfade', 200, 6)).toBe(194);
    expect(startAtSec('none', 200, 6)).toBe(Infinity);
    expect(startAtSec('gapless', 0, 0)).toBe(Infinity);
  });
  it('the two curves keep the power level and meet the ends', () => {
    const c = fadeCurves(33);
    expect([c.out[0], c.in[0]]).toEqual([1, 0]);
    expect(c.out[32]).toBeCloseTo(0);
    expect(c.in[32]).toBeCloseTo(1);
    for (let i = 0; i < 33; i++) expect(c.out[i] ** 2 + c.in[i] ** 2).toBeCloseTo(1);
  });
});

describe('handover scheduler', () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it('fires once when the start point is reached', () => {
    const fire = vi.fn();
    const s = new HandoverScheduler(fire);
    s.update({ kind: 'crossfade', durationSec: 200, currentSec: 100, fadeSec: 6 });
    vi.advanceTimersByTime(93_999);
    expect(fire).not.toHaveBeenCalled();
    vi.advanceTimersByTime(2);
    expect(fire).toHaveBeenCalledTimes(1);
    s.update({ kind: 'crossfade', durationSec: 200, currentSec: 195, fadeSec: 6 });
    vi.advanceTimersByTime(60_000);
    expect(fire).toHaveBeenCalledTimes(1);
  });
  it('a seek re-times it: back moves the start later, forward past it fires at once', () => {
    const fire = vi.fn();
    const s = new HandoverScheduler(fire);
    s.update({ kind: 'gapless', durationSec: 100, currentSec: 90, fadeSec: 0 });
    s.update({ kind: 'gapless', durationSec: 100, currentSec: 10, fadeSec: 0 }); // seek back
    vi.advanceTimersByTime(20_000);
    expect(fire).not.toHaveBeenCalled();
    s.update({ kind: 'gapless', durationSec: 100, currentSec: 99.95, fadeSec: 0 }); // seek forward
    expect(fire).toHaveBeenCalledTimes(1);
  });
  it('no next song: nothing is scheduled; a new song arms it again', () => {
    const fire = vi.fn();
    const s = new HandoverScheduler(fire);
    s.update({ kind: 'none', durationSec: 100, currentSec: 0, fadeSec: 6 });
    vi.advanceTimersByTime(200_000);
    expect(fire).not.toHaveBeenCalled();
    s.update({ kind: 'gapless', durationSec: 10, currentSec: 9.9, fadeSec: 0 });
    expect(fire).toHaveBeenCalledTimes(1);
    s.reset();
    s.update({ kind: 'gapless', durationSec: 10, currentSec: 0, fadeSec: 0 });
    vi.advanceTimersByTime(10_000);
    expect(fire).toHaveBeenCalledTimes(2);
  });
  it('the playback rate shortens the wait', () => {
    const fire = vi.fn();
    new HandoverScheduler(fire).update({ kind: 'gapless', durationSec: 100, currentSec: 0, fadeSec: 0, rate: 2 });
    vi.advanceTimersByTime(50_000);
    expect(fire).toHaveBeenCalledTimes(1);
  });
});
