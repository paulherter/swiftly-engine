import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { MusicPlaylist, TrackRow } from './api/music';

const ask = vi.fn();
vi.mock('./api/client', () => ({ v1: { musicPlaylist: (id: string, p: object) => ask(id, p) } }));
const { allOf, changed, firstPart, joined, restOf } = await import('./long-list');

const part = (from: number, to: number, nextAfter?: string): MusicPlaylist => {
  const n = Array.from({ length: to - from }, (_, i) => from + i);
  return { playlist: { id: 'p', name: 'Alles', trackCount: 6, durationMs: 60, updatedAt: 0 }, tracks: n.map((i) => ({ id: `t${i}`, durationMs: 10 }) as TrackRow), entryIds: n.map((i) => `e${i}`), nextAfter };
};
beforeEach(() => ask.mockReset());

describe('a playlist in parts', () => {
  it('reads as much again as was shown', () => {
    void firstPart('p');
    void firstPart('p', part(0, 700));
    expect(ask.mock.calls.map((c) => c[1])).toEqual([{ limit: 500 }, { limit: 700 }]);
  });
  it('shows nothing twice when the parts overlap', () => {
    const d = joined(part(0, 3, 'e2'), part(2, 5, 'e4'));
    expect(d.entryIds).toEqual(['e0', 'e1', 'e2', 'e3', 'e4']);
    expect(d.nextAfter).toBe('e4');
    expect(joined(d, part(5, 6)).nextAfter).toBeUndefined();
  });
  it('plays all of it, not only what is shown', async () => {
    ask.mockResolvedValue(part(3, 6));
    expect((await allOf('p', part(0, 3, 'e2'))).map((t) => t.id)).toEqual(['t0', 't1', 't2', 't3', 't4', 't5']);
    expect(ask).toHaveBeenCalledWith('p', { after: 'e2' });
    expect(restOf('p', part(0, 6))).toBeUndefined();
  });
  it('counts what is not shown when one goes, and goes on behind the last one left', () => {
    const d = part(0, 3, 'e2');
    const less = changed(d, { tracks: d.tracks.slice(0, 2), entryIds: d.entryIds.slice(0, 2) });
    expect([less.playlist.trackCount, less.playlist.durationMs, less.nextAfter]).toEqual([5, 50, 'e1']);
  });
});
