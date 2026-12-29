import type { AdminLibrary } from '../api/admin';
import type { Home, Item, Library } from '../api/types';

/**
 * Books, audiobooks and photos have no place in the browser: Swiftly is films, series and Live TV (and music in Swiftly Music).
 * Code and data stay; `VITE_SHELVES=1` at build time shows them (the tests of their own pages).
 */
export const shelvesInBrowser = import.meta.env.VITE_SHELVES === '1';

const LIBRARIES = ['books', 'photos'];
const ITEMS = ['photo', 'photo_album', 'book', 'audio_book'];

export const isShelf = (libraryKind: string): boolean => !shelvesInBrowser && LIBRARIES.includes(libraryKind);
/** A single book, audiobook, photo or photo folder: it has no title page and nothing to play here. */
export const isShelfItem = (i: Pick<Item, 'kind'>): boolean => !shelvesInBrowser && ITEMS.includes(i.kind);
export const withoutShelves = <T extends Pick<Library | AdminLibrary, 'kind'>>(list: T[]): T[] => list.filter((l) => !isShelf(l.kind));
/** Start without the rows of hidden libraries. `libs` is every library of this person, the hidden ones included. */
export const homeWithoutShelves = (h: Home, libs: Pick<Library, 'id' | 'kind'>[]): Home => {
  const hidden = new Set(libs.filter((l) => isShelf(l.kind)).map((l) => l.id));
  return { ...h, latest: h.latest.filter((r) => !hidden.has(r.libraryId)), continueWatching: h.continueWatching.filter((i) => !isShelfItem(i)) };
};
