// A title of the catalogue on the one page of every title: its address, what is asked for it, and how it reads as a title of the library.
import { resolve } from '$app/paths';
import { v1 } from '../api/client';
import { ApiError } from '../api/core';
import type { DiscoverCard, DiscoverDetail, Item, RequestRights, RequestRow } from '../api/types';
import { isOpenRequest, isPast, pickRequest, seasonPicks } from '../requests';
import { requestsFlag } from '../state/requests.svelte';

export type Place = Pick<DiscoverCard, 'kind' | 'tmdbId'>;
/** What the catalogue and the requests say about a title. `bare`: only what was known without the catalogue; `away` when that did not answer,
 *  `off` when nobody asks for anything here, `none` when it has no such title (for this person) and only a request speaks of it. `at`: when it was read. */
export type Known = { d: DiscoverDetail; rights: RequestRights | null; requests: RequestRow[]; bare?: 'loading' | 'away' | 'off' | 'none'; at: number };

/** The id on the title page of a title by its number in the catalogue: `movie-603`, `tv-1396`. No id of the library looks like that. */
export const outsideId = (p: Place): string => `${p.kind}-${p.tmdbId}`;
export function placeOf(id: string): Place | null {
  const m = /^(movie|tv)-(\d{1,10})$/.exec(id);
  return m ? { kind: m[1] as Place['kind'], tmdbId: Number(m[2]) } : null;
}
/** Where a title opens, here or not. `request`: the one the way is about. */
export const titleHref = (p: Place, request?: string): string => resolve('/item/[id]', { id: outsideId(p) }) + (request ? `?r=${encodeURIComponent(request)}` : '');

/** The titles of the tiles somebody pressed: the page has a name and a picture before the catalogue answers, and without it. */
const met = new Map<string, DiscoverCard>();
export function meetOutside(c: Omit<DiscoverCard, 'inLibrary' | 'year'> & { year?: number | null; inLibrary?: boolean }): void {
  const id = outsideId(c);
  const was = met.get(id);
  met.delete(id);
  // A tile knows less than the answer: what was known stays where it says nothing.
  met.set(id, { ...was, ...Object.fromEntries(Object.entries(c).filter(([, v]) => v !== undefined && v !== null)), kind: c.kind, tmdbId: c.tmdbId, title: c.title, inLibrary: c.inLibrary ?? false });
  if (met.size > 60) met.delete(met.keys().next().value as string);
}

/** The page of a title out of a tile or a request alone. */
function bareOf(p: Place, bare: NonNullable<Known['bare']>, requests: RequestRow[] = [], rights: RequestRights | null = null): Known | null {
  const r = pickRequest(requests, p);
  const card = met.get(outsideId(p)) ?? (r && { ...p, title: r.title, year: r.year, poster: r.poster, inLibrary: false });
  if (!card) return null;
  const of = new Map(requests.flatMap((x) => x.seasons).map((s) => [s.season, s.episodes]));
  const seasons = [...of].sort(([a], [b]) => a - b).map(([number, episodes]) => ({ number, episodes }));
  return { d: { card, request: r && { id: r.id, state: r.state }, seasons, seasonsHave: [], inLibrary: card.inLibrary }, rights, requests, bare, at: 0 };
}
/** Shown until the first answer. */
export const atFirst = (id: string): Known | null => ((p) => p && bareOf(p, 'loading'))(placeOf(id));

/** The page here of a title of the catalogue; '' while there is none, or none for this person. */
export const itemOf = (p: Place): Promise<string> => v1.discoverDetail(p.kind, p.tmdbId).then((d) => d.itemId ?? '', () => '');

/** `season`: the one to open there. `request`: the one it is about, the same season can have another one in 4K. */
export const libraryPage = (itemId: string, season?: number, request = ''): string => {
  const q = [season === undefined ? '' : `s=${season}`, request && `r=${encodeURIComponent(request)}`].filter(Boolean).join('&');
  return resolve('/item/[id]', { id: itemId }) + (q ? `?${q}` : '');
};

/** Reads what the catalogue and the requests say. `named`: the request a link is about; the list is cut at the newest ones. */
export async function readKnown(p: Place, named = ''): Promise<Known> {
  const rights = await v1.rights();
  const list = v1.requests(false);
  if (!rights.request) {
    const requests = (await list.catch(() => [])).filter((r) => r.kind === p.kind && r.tmdbId === p.tmdbId);
    const known = bareOf(p, 'off', requests, rights);
    // What is here opens whoever may ask for something.
    const itemId = await itemOf(p);
    if (itemId) return { d: { ...(known?.d ?? { card: { ...p, title: '', inLibrary: true }, seasons: [], seasonsHave: [] }), inLibrary: true, itemId }, rights, requests, bare: 'off', at: 0 };
    if (!known) throw new NotAllowed();
    return known;
  }
  const [got, all] = await Promise.all([v1.discoverDetail(p.kind, p.tmdbId).catch((e: unknown) => e as Error), list]);
  const requests = all.filter((r) => r.kind === p.kind && r.tmdbId === p.tmdbId);
  const wanted = [named, got instanceof Error ? '' : (got.request?.id ?? '')].filter((id) => id && !requests.some((r) => r.id === id));
  for (const id of new Set(wanted)) {
    const old = await v1.oneRequest(id).catch(() => null);
    if (old?.kind === p.kind && old.tmdbId === p.tmdbId) requests.push(old);
  }
  if (!(got instanceof Error)) {
    meetOutside({ ...got.card, inLibrary: got.inLibrary });
    return { d: got, rights, requests, at: Date.now() };
  }
  // A title the catalogue does not have (or not for this person) has no page, or only that of its request. One it does not answer for shows
  // what is known.
  const none = got instanceof ApiError && got.code === 'not_found';
  const known = none && !requests.length ? null : bareOf(p, none ? 'none' : 'away', requests, rights);
  if (!known) throw got;
  return known;
}
/** Nobody asks for anything here, or not this person, and nothing is known of the title. */
export class NotAllowed extends Error {}

/** The season a request is about, as long as that one is not all here or its 4K is still open. */
const seasonOf = (d: DiscoverDetail, r: RequestRow) => seasonPicks(d).find((s) => (s.mark !== 'have' || (r.is4k && isOpenRequest(r))) && r.seasons.some((x) => x.season === s.number))?.number;

/** Its page in the library, once it has one: at the season the request is about, and with the request while that has something to say. */
export function wayHome(k: Known, named = ''): string {
  const p = k.d.card;
  const r = pickRequest(k.requests, p, named);
  const itemId = k.d.itemId ?? r?.itemId ?? '';
  if (!itemId) return '';
  if (!r || isPast(r, k.d)) return libraryPage(itemId);
  const season = p.kind === 'tv' ? seasonOf(k.d, r) : undefined;
  // One that was declined, of something that came all the same: there it can be read and removed.
  const past = r.id === named && r.state === 'declined' && season === undefined;
  return libraryPage(itemId, season ?? (past && p.kind === 'tv' ? r.seasons[0]?.season : undefined), past || season !== undefined || isOpenRequest(r) ? r.id : '');
}

/** The title as the page of the library reads it. It has no files, so nothing plays. */
export function asItem({ d }: Known): Item {
  const c = d.card;
  return {
    id: outsideId(c), libraryId: '', kind: c.kind === 'tv' ? 'series' : 'movie', title: c.title, sortTitle: c.title, year: c.year ?? undefined, overview: c.overview ?? undefined,
    runtimeMs: (d.runtimeMinutes ?? 0) * 60_000, genres: d.genres, officialRating: d.certification, communityRating: c.rating ?? undefined, remoteTrailers: d.remoteTrailers,
    providerIds: { Tmdb: String(c.tmdbId) }, addedAt: 0, modifiedAt: 0, rev: 0, files: []
  };
}

/** Whether anybody asks for anything on this server; asks the server, and goes by what was known when it does not answer. */
export async function asksHere(): Promise<boolean> {
  await requestsFlag.refresh();
  return requestsFlag.enabled;
}
