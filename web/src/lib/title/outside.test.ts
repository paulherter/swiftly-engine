import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { DiscoverDetail, RequestRow } from '../api/types';
import { ApiError } from '../api/core';
import { requestsFlag } from '../state/requests.svelte';

const v1 = vi.hoisted(() => ({ rights: vi.fn(), requests: vi.fn(), oneRequest: vi.fn(), discoverDetail: vi.fn() }));
vi.mock('../api/client', () => ({ v1 }));
vi.mock('$app/paths', () => ({ resolve: (p: string, q?: Record<string, string>) => `/#${p.replace(/\[(\w+)\]/g, (_, k: string) => q?.[k] ?? '')}` }));
import { asItem, atFirst, meetOutside, NotAllowed, placeOf, readKnown, titleHref, wayHome, type Known } from './outside';

const rights = { request: true, request4k: false, autoApprove: false, manage: false, advanced: false, quotaDays: 7 };
const detail = (more: Partial<DiscoverDetail> = {}): DiscoverDetail => ({ card: { kind: 'movie', tmdbId: 603, title: 'Matrix', inLibrary: false }, seasons: [], seasonsHave: [], inLibrary: false, ...more });
const row = (more: Partial<RequestRow> = {}) => ({ id: 'r1', userId: 'u', kind: 'movie', state: 'approved', title: 'Matrix', year: 1999, poster: '/m.jpg', tmdbId: 603, createdAt: 1, seasons: [], ...more }) as RequestRow;
const known = (d: DiscoverDetail, requests: RequestRow[] = []): Known => ({ d, rights, requests, at: 1 });
const down = new ApiError('server', 'x', 'external_failed', 0, 502);

beforeEach(() => {
  vi.resetAllMocks();
  requestsFlag.enabled = true;
  v1.rights.mockResolvedValue(rights);
  v1.requests.mockResolvedValue([]);
  v1.oneRequest.mockRejectedValue(new Error());
});

describe('the address of a title that is not here', () => {
  it('names it by its number, and no id of the library reads as one', () => {
    expect(placeOf('movie-603')).toEqual({ kind: 'movie', tmdbId: 603 });
    expect(placeOf('tv-1396')).toEqual({ kind: 'tv', tmdbId: 1396 });
    for (const id of ['m1', '0198c2d4-aaaa-7000-8000-000000000001', 'movie-', 'movie-6x', 'person-3', '603']) expect(placeOf(id), id).toBeNull();
    expect(titleHref({ kind: 'tv', tmdbId: 9 }, 'r 1')).toBe('/#/item/tv-9?r=r%201');
  });
});

describe('what is known of a title', () => {
  it('without the catalogue it is what a tile or a request said, and it says so', async () => {
    v1.discoverDetail.mockRejectedValue(down);
    v1.requests.mockResolvedValue([row()]);
    const k = await readKnown({ kind: 'movie', tmdbId: 603 });
    expect([k.bare, k.d.card.title, k.d.card.poster]).toEqual(['away', 'Matrix', '/m.jpg']);
    meetOutside({ kind: 'movie', tmdbId: 604, title: 'Reloaded', overview: 'Mehr davon.' });
    expect((await readKnown({ kind: 'movie', tmdbId: 604 })).d.card.overview).toBe('Mehr davon.');
    expect(atFirst('movie-604')?.bare).toBe('loading');
    await expect(readKnown({ kind: 'movie', tmdbId: 605 })).rejects.toBe(down);
    expect(atFirst('movie-605')).toBeNull();
  });
  it('a title the catalogue does not have has no page', async () => {
    const none = new ApiError('server', 'x', 'not_found', 0, 404);
    v1.discoverDetail.mockRejectedValue(none);
    meetOutside({ kind: 'movie', tmdbId: 606, title: 'Weg' });
    await expect(readKnown({ kind: 'movie', tmdbId: 606 })).rejects.toBe(none);
  });
  it('without the right to ask there is only what a tile said', async () => {
    v1.rights.mockResolvedValue({ ...rights, request: false });
    v1.discoverDetail.mockRejectedValue(new ApiError('server', 'x', 'forbidden', 0, 403));
    await expect(readKnown({ kind: 'movie', tmdbId: 607 })).rejects.toBeInstanceOf(NotAllowed);
    meetOutside({ kind: 'movie', tmdbId: 607, title: 'Nur gesehen' });
    expect((await readKnown({ kind: 'movie', tmdbId: 607 })).bare).toBe('off');
  });
  it('without the right to ask a title that is here still leads to its page', async () => {
    v1.rights.mockResolvedValue({ ...rights, request: false });
    v1.discoverDetail.mockResolvedValue(detail({ inLibrary: true, itemId: 'm1' }));
    expect(wayHome(await readKnown({ kind: 'movie', tmdbId: 608 }))).toBe('/#/item/m1');
  });
  it('a title the catalogue does not have, but a request speaks of, is no outage', async () => {
    v1.discoverDetail.mockRejectedValue(new ApiError('server', 'x', 'not_found', 0, 404));
    v1.requests.mockResolvedValue([row({ tmdbId: 609, state: 'declined' })]);
    expect((await readKnown({ kind: 'movie', tmdbId: 609 })).bare).toBe('none');
  });
  it('the request a link names is read on its own when the list no longer has it, one of another title never', async () => {
    v1.discoverDetail.mockResolvedValue(detail());
    v1.oneRequest.mockResolvedValueOnce(row({ id: 'old', state: 'declined' }));
    expect((await readKnown({ kind: 'movie', tmdbId: 603 }, 'old')).requests.map((r) => r.id)).toEqual(['old']);
    v1.oneRequest.mockResolvedValueOnce(row({ id: 'else', tmdbId: 1 }));
    expect((await readKnown({ kind: 'movie', tmdbId: 603 }, 'else')).requests).toEqual([]);
  });
});

describe('the way to its page in the library', () => {
  const show = (more: Partial<DiscoverDetail> = {}) => detail({ card: { kind: 'tv', tmdbId: 9, title: 'S', inLibrary: true }, inLibrary: true, itemId: 's1', seasons: [{ number: 1, episodes: 4 }, { number: 2, episodes: 4 }], seasonsHave: [{ season: 1, episodes: 4 }], ...more });
  const of = (season: number, more: Partial<RequestRow> = {}) => row({ kind: 'tv', tmdbId: 9, seasons: [{ season, state: 'approved', episodes: 4 }], ...more });
  it('is none while it is not here', () => {
    expect(wayHome(known(detail(), [row()]))).toBe('');
  });
  it('goes there, and takes along a 4K request that is still open', () => {
    const here = detail({ inLibrary: true, itemId: 'm1' });
    expect(wayHome(known(here))).toBe('/#/item/m1');
    expect(wayHome(known(here, [row({ state: 'available' })]))).toBe('/#/item/m1');
    expect(wayHome(known(here, [row({ is4k: true, state: 'pending' })]))).toBe('/#/item/m1?r=r1');
  });
  it('goes to the season a request is about', () => {
    expect(wayHome(known(show(), [of(2)]))).toBe('/#/item/s1?s=2&r=r1');
  });
  it('keeps a declined request a link is about: it can be read there', () => {
    expect(wayHome(known(detail({ inLibrary: true, itemId: 'm1' }), [row({ state: 'declined' })]), 'r1')).toBe('/#/item/m1?r=r1');
    expect(wayHome(known(show(), [of(1, { state: 'declined' })]), 'r1')).toBe('/#/item/s1?s=1&r=r1');
  });
});

it('reads like a title of the library that has no files', () => {
  const i = asItem(known(detail({ card: { kind: 'tv', tmdbId: 9, title: 'S', year: 2020, overview: 'Text', rating: 7, inLibrary: false }, runtimeMinutes: 50, genres: ['Drama'], certification: '12', remoteTrailers: [{ url: 'https://www.youtube.com/watch?v=a' }] })));
  expect(i).toMatchObject({ id: 'tv-9', kind: 'series', title: 'S', year: 2020, overview: 'Text', communityRating: 7, runtimeMs: 3_000_000, genres: ['Drama'], officialRating: '12', files: [] });
  expect(i.remoteTrailers).toHaveLength(1);
});
