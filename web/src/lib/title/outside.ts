// What the page of a title from the catalogue fetches: for the router, which asks before it opens the page, and for the page itself.
import { resolve } from '$app/paths';
import { v1 } from '../api/client';
import type { DiscoverCard, DiscoverDetail, RequestRights, RequestRow } from '../api/types';
import { allThere, isOpenRequest, isPast, pickRequest, seasonPicks } from '../requests';
import { requestsFlag } from '../state/requests.svelte';
import type { Source } from '../state/visit.svelte';

export type Outside = {
  d: DiscoverDetail;
  rights: RequestRights;
  request: RequestRow | null;
  /** every request for it, one season can have its own */
  all: RequestRow[];
  /** its page here, once a part of it is on the server */
  itemId: string;
  /** This address has no page of its own, that one has: the title is here. */
  to?: string;
};

/** `named`: the request a link is about, when it is about one. */
export const outsideKey = (kind: string, id: string | number, named: string): string => `${kind === 'tv' ? 'tv' : 'movie'}/${Number(id)}/${named}`;

/** The page here of a title of the catalogue, by its number; '' while there is none, or none for this person. */
export const itemOf = (c: DiscoverCard): Promise<string> => v1.discoverDetail(c.kind, c.tmdbId).then((d) => d.itemId ?? '', () => '');

/** `season`: the one to open there. */
export const libraryPage = (itemId: string, season?: number): string => resolve('/item/[id]', { id: itemId }) + (season === undefined ? '' : `?s=${season}`);

/** The season a request is about, as long as that one is not all here or its 4K is still open. */
const seasonOf = (d: DiscoverDetail, r: RequestRow | null) => (r && seasonPicks(d).find((s) => (s.mark !== 'have' || (r.is4k && isOpenRequest(r))) && r.seasons.some((x) => x.season === s.number)))?.number;

/** `off`: nobody asks for anything here, or not this person. */
export const outsidePage: Source<Outside | 'off'> = {
  name: 'outside',
  async get(key) {
    const [part, number, ...rest] = key.split('/');
    const [kind, id] = [part === 'tv' ? ('tv' as const) : ('movie' as const), Number(number)];
    await requestsFlag.refresh();
    if (!requestsFlag.enabled) return 'off';
    const rights = await v1.rights();
    if (!rights.request) return 'off';
    const [d, all] = await Promise.all([v1.discoverDetail(kind, id), v1.requests(false)]);
    const named = rest.join('/') || d.request?.id || '';
    let request = pickRequest(all, { kind, tmdbId: id }, named);
    if (named && request?.id !== named) request = (await v1.oneRequest(named).catch(() => null)) ?? request;
    if (isPast(request, d)) request = null;
    const itemId = request?.itemId ?? d.itemId ?? '';
    // A link to a request that was declined, of something that came all the same: only here it can be read and removed.
    const past = !!rest.join('/') && request?.state === 'declined' && (kind === 'movie' || (request.seasons.length > 0 && request.seasons.every((s) => seasonPicks(d).some((x) => x.number === s.season && x.mark === 'have'))));
    const here = !!itemId && !past && (kind === 'tv' || (allThere(d) && !(request && isOpenRequest(request))));
    return { d, rights, request, itemId, all: all.filter((r) => r.kind === kind && r.tmdbId === id), ...(here ? { to: libraryPage(itemId, seasonOf(d, request)) } : {}) };
  }
};
