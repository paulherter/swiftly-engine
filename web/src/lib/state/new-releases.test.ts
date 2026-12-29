import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../api/core';
import type { NewReleases } from '../api/music';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/paths', () => ({ resolve: (p: string) => p }));
vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {}, removeItem: () => {} });
vi.stubGlobal('location', new URL('http://nas.local:8090/web/'));

const { loadReleases, forgetReleases, cachedReleases } = await import('./new-releases');
const rel = { title: 'Neu erschienen', available: true, partial: false, since: '2026-09-05', items: [] } as NewReleases;

describe('new releases row', () => {
  beforeEach(() => forgetReleases());

  it('asks once per session after a good answer', async () => {
    const ask = vi.fn().mockResolvedValue(rel);
    expect((await loadReleases(ask)).kind).toBe('ready');
    expect((await loadReleases(ask)).kind).toBe('ready');
    expect(ask).toHaveBeenCalledOnce();
  });

  it('a 429 gives the row an error state and is asked again next time', async () => {
    const ask = vi.fn().mockRejectedValueOnce(new ApiError('server', 'busy', 'rate_limited', 30, 429)).mockResolvedValue(rel);
    expect((await loadReleases(ask)).kind).toBe('error');
    expect((await loadReleases(ask)).kind).toBe('ready');
    expect(ask).toHaveBeenCalledTimes(2);
  });

  it('two callers at once share one call', async () => {
    const ask = vi.fn().mockResolvedValue(rel);
    await Promise.all([loadReleases(ask), loadReleases(ask)]);
    expect(ask).toHaveBeenCalledOnce();
  });

  it('a throttled answer (empty, with a retry hint) is not kept', async () => {
    const ask = vi.fn().mockResolvedValueOnce({ ...rel, partial: true, retryAfterSecs: 30 }).mockResolvedValue(rel);
    expect((await loadReleases(ask)).kind).toBe('ready');
    expect(cachedReleases()).toBeNull();
    await loadReleases(ask);
    expect(ask).toHaveBeenCalledTimes(2);
    expect(cachedReleases()).not.toBeNull();
  });
});
