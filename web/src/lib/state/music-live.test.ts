import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { withProgress, type MusicRequest } from '../api/music';
import { standing } from '../outside-music';
import { stateLabel } from '../requests';
import type { Said } from './events';

vi.mock('../api/client', () => ({ v1: {} }));
vi.mock('$app/paths', () => ({ resolve: (p: string) => p }));
import { followMusic, needsOfMusic, put } from './music-live';

const row = (more: Partial<MusicRequest> = {}): MusicRequest => ({ area: 'music', id: 'aa0b', kind: 'album', mbid: 'm1', title: 'Glut', state: 'processing', userId: 'u1', createdAt: 5, updatedAt: 5, ...more });

describe('the percent of music', () => {
  it('stands in the words, as with a film', () => expect(stateLabel(withProgress(row({ percent: 42 }))).text).toMatch(/42.?%/));
  it('is left out for an artist: that number counts albums', () => expect(stateLabel(withProgress(row({ kind: 'artist', percent: 42 }))).text).not.toMatch(/42/));
  it('comes to the page of the album from the list, which alone knows it', () => {
    const r = withProgress(row({ percent: 42 }));
    expect(standing({ id: 'aa0b', state: 'processing' }, r)).toBe(r);
    expect(standing({ state: 'processing' }, r)).toEqual({ state: 'processing' });
    expect(standing(null, r)).toBeNull();
  });
});

describe('a list that moves by itself', () => {
  it('takes the newer word on a row it has, and a new one in its place', () => {
    const l = [row({ id: 'b', createdAt: 9 }), row()];
    expect(put(l, row({ state: 'available', updatedAt: 6 }), { id: 'u1' })[1].state).toBe('available');
    expect(put(l, row({ state: 'pending', updatedAt: 4 }), { id: 'u1' })[1].state).toBe('processing');
    expect(put(l, row({ id: 'c', createdAt: 7 }), { id: 'u1' }).map((r) => r.id)).toEqual(['b', 'c', 'aa0b']);
  });
  it('shows a request of somebody else only to who manages them', () => {
    const got = row({ id: 'c', userId: 'u2' });
    expect(put([row()], got, { id: 'u1' })).toHaveLength(1);
    expect(put([row()], got, { id: 'u1', manage: true })).toHaveLength(2);
  });
  it('asks for a percent, waits for a state and rests when all is over', () => {
    expect(needsOfMusic(row({ progress: 3 }))).toBe('soon');
    expect(needsOfMusic(row())).toBe('news');
    expect(needsOfMusic(row({ state: 'available' }))).toBe('off');
  });
});

describe('the socket', () => {
  beforeEach(() => void vi.stubGlobal('document', { visibilityState: 'visible', addEventListener: () => {}, removeEventListener: () => {} }));
  afterEach(() => void vi.unstubAllGlobals());
  it('is heard for music, not for films', () => {
    const ears = new Map<string, (m: Said) => void>();
    const told = vi.fn();
    const f = followMusic({ look: async () => {}, now: () => [], told }, { up: true, hold: () => () => {}, on: (type, hear) => (ears.set(type, hear), () => ears.delete(type)), onLink: () => () => {} });
    expect([...ears.keys()]).toEqual(['music_request']);
    ears.get('music_request')!({ type: 'music_request', request: row({ percent: 7 }) });
    expect(told).toHaveBeenCalledWith(expect.objectContaining({ id: 'aa0b', progress: 7 }));
    f.stop();
    expect(ears.size).toBe(0);
  });
  it('tells which one was taken back in another window', () => {
    const ears = new Map<string, (m: Said) => void>();
    const gone = vi.fn();
    const f = followMusic({ look: async () => {}, now: () => [], told: () => {}, gone }, { up: true, hold: () => () => {}, on: (type, hear) => (ears.set(type, hear), () => ears.delete(type)), onLink: () => () => {} });
    ears.get('request_removed')?.({ type: 'request_removed', id: 'aa0b' });
    expect(gone).toHaveBeenCalledWith('aa0b');
    f.stop();
  });
});
