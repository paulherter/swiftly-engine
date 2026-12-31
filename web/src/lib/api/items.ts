// Browsing: libraries, home, items, people, pictures.
import { api, call, qs, root, together } from './core';
import type { SeriesRef } from '../home-rules';
import type { DeleteAnswer, DeletePreview, Extra, GenreCount, LetterIndex, Home, Item, ItemPage, ItemsQuery, Library, NextEpisode, Person, PersonDetail, UserData, UserDataPatch } from './types';

/** The films and series of the tiles on the way: the page of one can then ask for all it needs together, before the title itself answers. */
const met = new Map<string, Met>();
export type Met = Pick<Item, 'id' | 'kind' | 'rev' | 'images'>;
const MOST_MET = 5000;
export const metItem = (id: string): Met | undefined => met.get(id);
function meet({ id, kind, rev, images }: Met): void {
  if (met.size >= MOST_MET) met.clear();
  met.set(id, { id, kind, rev, images });
}
function noted<T extends Item[] | undefined>(l: T): T {
  for (const i of l ?? []) if (i.kind === 'series' || i.kind === 'movie') meet(i);
  return l;
}
const notedPage = (p: ItemPage): ItemPage => (noted(p.items), p);

export const itemsApi = {
  libraries: () => together<{ libraries: Library[] }>('/libraries').then((r) => r.libraries),
  home: (limit = 20) =>
    // The titles to request stand on a page of their own here: without them the answer never waits for the catalogue.
    call<Home>('GET', `/home${qs({ limit, discover: false })}`).then((h) => {
      for (const l of [h.continueWatching, h.nextUp, ...h.latest.map((r) => r.items)]) noted(l);
      for (const s of Object.values(h.series ?? {})) meet({ ...s, kind: 'series' });
      return h;
    }),
  items: (q: ItemsQuery) => call<ItemPage>('GET', `/items${qs(q)}`).then(notedPage),
  letters: (q: Pick<ItemsQuery, 'kind' | 'libraryId' | 'recursive' | 'genre'>) => call<LetterIndex>('GET', `/items/letters${qs(q)}`),
  /** The genres of one kind in a library (or all), A to Z, with how many titles each; only what this person may see. */
  genres: (q: { kind: 'movie' | 'series'; libraryId?: string }) => call<{ genres: GenreCount[] }>('GET', `/genres${qs(q)}`).then((r) => r.genres),
  /** Members of a collection (box set), paged like `items`. */
  collectionItems: (collection: string, q: Pick<ItemsQuery, 'cursor' | 'limit'> = {}) => call<ItemPage>('GET', `/items${qs({ collection, ...q })}`).then(notedPage),
  similar: (id: string, limit = 18) => call<ItemPage>('GET', `/items/${id}/similar?limit=${limit}`).then((r) => noted(r.items)),
  /** Where a series goes on, or what follows the episode that plays. The server decides, for every page the same. */
  next: (id: string) => call<NextEpisode>('GET', `/items/${id}/next`),
  extras: (id: string) => call<{ items: Extra[] }>('GET', `/items/${id}/extras`).then((r) => r.items),
  people: (id: string) => call<{ people: Person[] }>('GET', `/items/${id}/people`).then((r) => r.people),
  person: (id: string) => call<PersonDetail>('GET', `/persons/${id}`),
  /** Movies, series, episodes and people in one go (the engine's /search); `signal` cancels a lookup that typing has overtaken. */
  search: (q: string, signal?: AbortSignal) =>
    call<{ movies: Item[]; series: Item[]; episodes: Item[]; people: { id: string; name: string; imageTag?: string; tmdbId?: number }[]; episodeSeries?: Record<string, SeriesRef> }>('GET', `/search${qs({ q, kinds: 'movie,series,episode,person', limit: 30 })}`, undefined, {}, signal).then((r) => (noted(r.movies), noted(r.series), r)),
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
/** A title and its pictures, or the mark of the one picture. */
export type Marked = Pick<Item, 'rev' | 'images'> | number | string;
/** The browser keeps what it got under a mark for a year. A title's change number also goes up with a new episode or a found intro, so it only
 *  stands in for a picture without a mark of its own. */
const markOf = (kind: ImageKind, of?: Marked) => (typeof of === 'object' ? of.images?.[kind]?.tag || of.rev : of);
/** Pictures: the image route of the engine (no v1 image route exists yet; see HANDOVER.md). */
export function imageUrl(id: string, kind: ImageKind, maxWidth: number, of?: Marked): string {
  return new URL(`items/${id}/images/${kind}${qs({ maxWidth, quality: 80, tag: markOf(kind, of) })}`, root()).href;
}
/** The still of an episode: its primary picture (the engine keeps no `thumb` for one). Empty = it has none, so none is asked for. */
export const stillUrl = (e: Pick<Item, 'id' | 'rev' | 'images'>, maxWidth = 600): string => (e.images?.primary ? imageUrl(e.id, 'primary', maxWidth, e) : '');

/** `wide` for the top of a page, `person` for a round picture, `still` for an episode, `logo` for a streaming service; without one the size of a tile. */
export type OutsideSize = 'wide' | 'person' | 'still' | 'logo';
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
