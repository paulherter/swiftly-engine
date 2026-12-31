import { beforeEach, expect, it, vi } from 'vitest';

type Ask = { sort?: string; cursor?: string };
const asked: Ask[] = [];
let count = 9;
let hold: Promise<void> | undefined;
/** Three albums to a page; the cursor names the order it belongs to. */
const albums = async ({ sort = '', cursor }: Ask) => {
  asked.push({ sort, cursor });
  await hold;
  const at = Number(cursor?.split(':')[1] ?? 0);
  const items = Array.from({ length: Math.min(3, count - at) }, (_, i) => ({ id: `${sort}${at + i}`, title: `${at + i}` }));
  return { items, total: count, sort, sorts: [], ...(at + 3 < count && { nextCursor: `${sort}:${at + 3}` }) };
};
const none = async () => ({ items: [], total: 0, sort: '', sorts: [] });
vi.mock('../api/client', () => ({ v1: { musicAlbums: (q: Ask) => albums(q), musicArtists: () => none(), musicTracks: () => none(), musicPlaylists: async () => [] }, ApiError: class extends Error {} }));
const { MusicLibrary } = await import('./music-library.svelte');

beforeEach(() => {
  asked.length = 0;
  count = 9;
  hold = undefined;
});

it('another order picked while a long list is read again does not mix the two', async () => {
  const lib = new MusicLibrary('orders');
  await lib.load();
  await lib.loadMore();
  // One came: the list is read as far as it stood, page by page.
  count = 10;
  const again = lib.load();
  lib.sortBy('alpha');
  await again;
  await vi.waitFor(() => expect(asked.filter((a) => a.sort === 'alpha')).not.toHaveLength(0));
  for (const a of asked) if (a.cursor) expect(a.cursor.split(':')[0]).toBe(a.sort);
});

it('scrolled on at once after coming back, the list does not get shorter again', async () => {
  const lib = new MusicLibrary('back');
  await lib.load();
  await lib.loadMore();
  let go = () => {};
  hold = new Promise((ok) => (go = ok));
  const back = lib.load();
  const more = lib.loadMore();
  go();
  await Promise.all([back, more]);
  expect(lib.albums.items).toHaveLength(9);
});
