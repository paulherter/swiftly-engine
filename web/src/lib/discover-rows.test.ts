import { expect, test } from 'vitest';
import type { DiscoverItem, RequestRow } from './api/types';
import { cardOf, longer, standing, type FoundList } from './discover-rows';

const item = (tmdbId: number, more: Partial<DiscoverItem> = {}): DiscoverItem => ({ kind: 'movie', tmdbId, title: `Film ${tmdbId}`, status: 'none', ...more });
const list = (ids: number[], next: number | null): FoundList => ({ items: ids.map((n) => cardOf(item(n))!), next });
const ids = (l: FoundList) => l.items.map((c) => c.tmdbId);
const request = (tmdbId: number, more: Partial<RequestRow> = {}) => ({ id: `r${tmdbId}`, kind: 'movie', tmdbId, state: 'processing', progress: 62, ...more }) as RequestRow;

test('a tile says whether the title is here, asked for or missing', () => {
  expect(cardOf(item(1))).toMatchObject({ inLibrary: false, request: null });
  expect(cardOf(item(1, { status: 'available' }))).toMatchObject({ inLibrary: true, request: null });
  expect(cardOf(item(1, { status: 'pending', requestId: 'r1' }))?.request).toEqual({ id: 'r1', state: 'pending' });
  expect(cardOf(item(1, { status: 'requested' }))?.request).toEqual({ id: undefined, state: 'approved' });
  expect(cardOf(item(1, { status: 'partial' }))).toMatchObject({ inLibrary: false, request: { state: 'partially_available' } });
  expect(cardOf(item(1, { kind: 'album' }))).toBeNull();
  expect(cardOf({ ...item(1), tmdbId: undefined })).toBeNull();
});

test('pages follow each other without doubles; a film and a series may share a number', () => {
  const both = longer(list([1, 2, 3], 2), { items: [cardOf(item(3))!, cardOf(item(3, { kind: 'tv' }))!, cardOf(item(4))!], next: 3 });
  expect(both.items.map((c) => `${c.kind}${c.tmdbId}`)).toEqual(['movie1', 'movie2', 'movie3', 'tv3', 'movie4']);
  expect(both.next).toBe(3);
});

test('a request of the page counts before what the row said', () => {
  const c = cardOf(item(1))!;
  expect(standing(c, [request(2)]).request).toBeNull();
  expect(standing(c, [request(1)]).request).toMatchObject({ id: 'r1', state: 'processing', progress: 62 });
  expect(standing(c, [request(1, { state: 'declined' }), request(1, { is4k: true })]).request).toBeNull();
  const asked = cardOf(item(1, { status: 'requested', requestId: 'r1' }))!;
  expect(standing(asked, []).request).not.toBeNull();
  expect(standing(asked, [], ['r1']).request).toBeNull();
});

test('a request that ends counts before what the row said', () => {
  const asked = cardOf(item(1, { status: 'requested', requestId: 'r1' }))!;
  const ended = (state: RequestRow['state']) => request(1, { state });
  // The row said asked for: the end of that request is newer.
  expect(standing(asked, [ended('available')])).toMatchObject({ inLibrary: true, request: null });
  expect(standing(asked, [ended('declined')])).toMatchObject({ inLibrary: false, request: null });
  expect(standing(asked, [ended('failed')])).toMatchObject({ inLibrary: false, request: null });
  // Somebody asked, and it came, while the page was open: the row never knew.
  const bare = cardOf(item(1))!;
  expect(standing(bare, [], [], { r1: ended('available') })).toMatchObject({ inLibrary: true, request: null });
  // An old one whose title was deleted since: the row is the newer one.
  expect(standing(bare, [ended('available'), request(1, { state: 'partially_available' })])).toMatchObject({ inLibrary: false, request: null });
  // Asked for again after it was declined.
  expect(standing(asked, [ended('declined'), request(1, { id: 'r9' })]).request).toMatchObject({ id: 'r9' });
});
