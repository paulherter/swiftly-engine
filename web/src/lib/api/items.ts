// Browsing: libraries, home, items, people, pictures.
import { api, call, qs, root } from './core';
import type { DeleteAnswer, DeletePreview, Extra, GenreCount, LetterIndex, Home, Item, ItemPage, ItemsQuery, Library, Person, PersonDetail, UserData, UserDataPatch } from './types';

export const itemsApi = {
  libraries: () => call<{ libraries: Library[] }>('GET', '/libraries').then((r) => r.libraries),
  home: (limit = 20) => call<Home>('GET', `/home${qs({ limit })}`),
  items: (q: ItemsQuery) => call<ItemPage>('GET', `/items${qs(q)}`),
  letters: (q: Pick<ItemsQuery, 'kind' | 'libraryId' | 'recursive' | 'genre'>) => call<LetterIndex>('GET', `/items/letters${qs(q)}`),
  /** The genres of one kind in a library (or all), A to Z, with how many titles each; only what this person may see. */
  genres: (q: { kind: 'movie' | 'series'; libraryId?: string }) => call<{ genres: GenreCount[] }>('GET', `/genres${qs(q)}`).then((r) => r.genres),
  /** Members of a collection (box set), paged like `items`. */
  collectionItems: (collection: string, q: Pick<ItemsQuery, 'cursor' | 'limit'> = {}) => call<ItemPage>('GET', `/items${qs({ collection, ...q })}`),
  similar: (id: string, limit = 18) => call<ItemPage>('GET', `/items/${id}/similar?limit=${limit}`).then((r) => r.items),
  extras: (id: string) => call<{ items: Extra[] }>('GET', `/items/${id}/extras`).then((r) => r.items),
  people: (id: string) => call<{ people: Person[] }>('GET', `/items/${id}/people`).then((r) => r.people),
  person: (id: string) => call<PersonDetail>('GET', `/persons/${id}`),
  /** Movies, series, episodes and people in one go (the engine's /search); `signal` cancels a lookup that typing has overtaken. */
  search: (q: string, signal?: AbortSignal) =>
    call<{ movies: Item[]; series: Item[]; episodes: Item[]; people: { id: string; name: string; imageTag?: string; tmdbId?: number }[] }>('GET', `/search${qs({ q, kinds: 'movie,series,episode,person', limit: 30 })}`, undefined, {}, signal),
  item: (id: string) => call<Item>('GET', `/items/${id}`),
  /** Whether anybody could delete this title: only then its page shows "Löschen". */
  deleteOffer: (id: string) => call<{ offered: boolean }>('GET', `/items/${id}/delete-offer`).then((r) => r.offered),
  /** What can be deleted of a title with its files; reads only and may take a few seconds. */
  deletePreview: (id: string) => call<DeletePreview>('GET', `/items/${id}/delete-preview`),
  /** Deletes the ticked parts of exactly that preview, `files` names every entry of their lists; it goes on when the page closes. */
  deleteTitle: (id: string, fingerprint: string, parts: string[], files: string[]) => call<DeleteAnswer>('POST', `/items/${id}/delete`, { fingerprint, parts, files }),
  patchUserData: (id: string, p: UserDataPatch) => call<UserData>('PATCH', `/user-data/${id}`, p)
};

export type ImageKind = 'primary' | 'backdrop' | 'thumb' | 'logo' | 'banner' | 'disc';
/** Pictures: the image route of the engine (no v1 image route exists yet; see HANDOVER.md). */
export function imageUrl(id: string, kind: ImageKind, maxWidth: number, rev?: number | string): string {
  return new URL(`items/${id}/images/${kind}${qs({ maxWidth, quality: 80, tag: rev })}`, root()).href;
}
/** The still of an episode: its primary picture (the engine keeps no `thumb` for one). Empty = it has none, so none is asked for. */
export const stillUrl = (e: Pick<Item, 'id' | 'rev' | 'images'>, maxWidth = 600): string => (e.images?.primary ? imageUrl(e.id, 'primary', maxWidth, e.rev) : '');

/** `wide` for the top of a page, `person` for a round picture; without one the size of a tile. */
export type OutsideSize = 'wide' | 'person';
const posters = new Map<string, Promise<string | null>>();
/** The engine gives one person 240 posters a minute (POSTERS_PER_MINUTE in engine-requests). Beyond this many they wait, the name stands in for them. */
const POSTERS_A_MINUTE = 200;
let fetched: number[] = [];
const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));
async function fetchPoster(path: string, size?: OutsideSize): Promise<string | null> {
  const url = api(`/discover/poster${qs({ path, size })}`);
  for (let attempt = 0; attempt < 3; ) {
    const now = Date.now();
    fetched = fetched.filter((t) => now - t < 60_000);
    if (fetched.length >= POSTERS_A_MINUTE) {
      await pause(fetched[0] + 60_100 - now);
      continue;
    }
    fetched.push(now);
    const r = await fetch(url, { credentials: 'same-origin' });
    if (r.ok) {
      const b = await r.blob();
      // Out of the browser's own cache it cost nothing.
      const seen = performance.getEntriesByName(url).at(-1) as PerformanceResourceTiming | undefined;
      if (seen?.transferSize === 0 && seen.decodedBodySize > 0) fetched.splice(fetched.indexOf(now), 1);
      return URL.createObjectURL(b);
    }
    if (r.status !== 429) return null;
    attempt++;
    await pause(1000 * Math.min(60, Number(r.headers.get('retry-after')) || 10));
  }
  return null;
}
/** A request poster (or another picture of the catalogue) through the engine (the CSP allows no third-party picture host). A blob address, or null when it fails. */
export function posterUrl(path: string, size?: OutsideSize): Promise<string | null> {
  const key = `${size ?? ''}${path}`;
  let p = posters.get(key);
  if (!p) {
    p = fetchPoster(path, size).catch(() => null);
    posters.set(key, p);
    // One that failed is asked for again the next time.
    void p.then((u) => !u && posters.delete(key));
  }
  return p;
}

/** The profile picture of a user: the engine's image route for users (the same one the Jellyfin-compatible apps use). */
export function userImageUrl(userId: string, maxWidth = 96): string {
  return new URL(`Users/${userId}/Images/Primary${qs({ maxWidth })}`, root()).href;
}
