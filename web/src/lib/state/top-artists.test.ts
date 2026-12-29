import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { TopArtists } from '../api/music';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/paths', () => ({ resolve: (p: string) => p }));
vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {}, removeItem: () => {} });
vi.stubGlobal('location', new URL('http://nas.local:8090/web/'));

const { loadTopArtists, forgetTopArtists, cachedTopArtists } = await import('./top-artists');
const row = { title: 'Beliebte Künstler', available: true, items: [{ mbid: 'a', name: 'A', listenCount: 1, inLibrary: false }] } as TopArtists;

describe('top artists row', () => {
  beforeEach(() => forgetTopArtists());

  it('asks once per session after a good answer', async () => {
    const ask = vi.fn().mockResolvedValue(row);
    await loadTopArtists(ask);
    expect(cachedTopArtists()).toEqual(row);
    await loadTopArtists(ask);
    expect(ask).toHaveBeenCalledOnce();
  });

  it('an empty or failed answer is not kept and asked again next time', async () => {
    const ask = vi.fn().mockResolvedValueOnce({ ...row, items: [] }).mockRejectedValueOnce(new Error('x')).mockResolvedValue(row);
    expect((await loadTopArtists(ask)).kind).toBe('ready');
    expect(cachedTopArtists()).toBeNull();
    expect((await loadTopArtists(ask)).kind).toBe('error');
    expect((await loadTopArtists(ask)).kind).toBe('ready');
    expect(ask).toHaveBeenCalledTimes(3);
  });
});
