// Requests (Seerr) and discovery.
import { call, qs } from './core';
import type { DeleteAnswer, Deletion, DeletionFiles, DiscoverCard, DiscoverDetail, DiscoverRow, FoundPerson, PersonFilms, RequestRights, RequestRow, SeasonEpisode, StreamService } from './types';

/** What a manager may choose while approving (`POST /requests/{id}/approve`); every field is optional. */
export interface ApproveChoices { server?: string; profile?: number; root?: string; tags?: number[]; seasons?: number[]; languageProfile?: number }

/** What may be chosen while asking: 4K with its right, the other two with the right to choose. */
export interface Wish { is4k?: boolean; profileId?: number; rootFolder?: string }

export interface RequestEdit { seasons?: number[]; profileId?: number; rootFolder?: string }

export interface ArrOption {
  id: string; kind: 'radarr' | 'sonarr'; name: string; is4k: boolean; isDefault: boolean; reachable: boolean;
  profiles: { id: number; name: string }[]; rootFolders: { id: number; path: string }[]; tags: { id: number; name: string }[];
  languageProfiles: { id: number; name: string }[];
  /** What a title or a request gets there when nobody chooses; only when one was named, and absent when it cannot be known. */
  standardProfileId?: number; standardRootFolder?: string; standardLanguageProfileId?: number;
  /** The named request goes here when nobody picks another. */
  target?: boolean;
}

/** The answer of the detail route: the built-in service puts the title under `card` and `inLibrary` beside it, a Seerr spreads the title. */
type DetailAnswer = Omit<DiscoverDetail, 'card' | 'inLibrary' | 'seasonsHave'> & Partial<Pick<DiscoverDetail, 'inLibrary' | 'seasonsHave'> & Omit<DiscoverCard, 'request'>> & { card?: Omit<DiscoverCard, 'inLibrary'> };

export interface WatchTitle { kind: 'movie' | 'tv'; tmdbId: number; title: string; year?: number; poster?: string | null; addedAt: number; itemId?: string | null; request?: DiscoverCard['request'] }
export type AutoResult = 'off' | 'requested' | 'blocked' | 'limit' | 'busy' | 'failed';
export interface WatchAdded { kind: 'movie' | 'tv'; tmdbId: number; title: string; added: boolean; auto: { result: AutoResult; message?: string | null; request?: RequestRow } }

export const requestsApi = {
  /** The titles outside the library on the user's watchlist. */
  watchlist: () => call<{ titles: WatchTitle[] }>('GET', '/requests/watchlist').then((r) => r.titles),
  watchAdd: (kind: 'movie' | 'tv', tmdbId: number) => call<WatchAdded>('PUT', `/requests/watchlist/${kind}/${tmdbId}`),
  watchRemove: (kind: 'movie' | 'tv', tmdbId: number) => call<{ deleted: boolean }>('DELETE', `/requests/watchlist/${kind}/${tmdbId}`),
  /** The user's own switch for requests made from the watchlist. */
  autoRequest: () => call<{ available: boolean; enabled: boolean }>('GET', '/requests/auto'),
  setAutoRequest: (enabled: boolean) => call<{ available: boolean; enabled: boolean }>('PUT', '/requests/auto', { enabled }),
  rights: () => call<RequestRights>('GET', '/requests/rights'),
  /** Wishes for titles to be deleted: the own ones, for who manages requests all. */
  deletions: (state?: Deletion['state']) => call<{ deletions: Deletion[]; total: number }>('GET', `/requests/deletions${qs({ state, music: true, limit: 200 })}`).then((r) => r.deletions),
  deletionOf: (itemId: string) => call<{ allowed: boolean; request: Deletion | null }>('GET', `/requests/deletions/item/${itemId}`),
  askDeletion: (itemId: string, seasons: number[], reason?: string) => call<Deletion>('POST', '/requests/deletions', { itemId, seasons, ...(reason ? { reason } : {}) }),
  withdrawDeletion: (id: string) => call<Deletion>('POST', `/requests/deletions/${id}/withdraw`),
  declineDeletion: (id: string, reason?: string) => call<Deletion>('POST', `/requests/deletions/${id}/decline`, reason ? { reason } : {}),
  /** Removed by hand. */
  deletionFiles: (id: string) => call<DeletionFiles>('GET', `/requests/deletions/${id}/files`),
  approveMusicDeletion: (id: string, fingerprint: string) => call<{ done: boolean; gone: number; request: Deletion }>('POST', `/requests/deletions/${id}/approve`, { fingerprint }),
  completeRequest: (id: string) => call<RequestRow>('POST', `/requests/${id}/complete`),
  notCompleteRequest: (id: string) => call<RequestRow>('DELETE', `/requests/${id}/complete`),
  deletionDone: (id: string) => call<Deletion>('POST', `/requests/deletions/${id}/done`),
  /** The yes: deletes what was ticked in the preview, as `deleteTitle` does. */
  approveDeletion: (id: string, fingerprint: string, parts: string[], files: string[]) => call<DeleteAnswer>('POST', `/requests/deletions/${id}/approve`, { fingerprint, parts, files }),
  requests: (mine = true) => call<{ requests: RequestRow[] }>('GET', `/requests${qs({ mine, limit: 100 })}`).then((r) => r.requests),
  /** Everything that waits for a manager, however old it is. */
  async waiting(): Promise<RequestRow[]> {
    const all: RequestRow[] = [];
    for (;;) {
      const { requests } = await call<{ requests: RequestRow[] }>('GET', `/requests${qs({ mine: false, state: 'pending', limit: 200, offset: all.length })}`);
      all.push(...requests);
      if (requests.length < 200) return all;
    }
  },
  request: (kind: 'movie' | 'tv', tmdbId: number, seasons?: number[], wish: Wish = {}) => call<RequestRow>('POST', '/requests', { kind, tmdbId, ...(seasons ? { seasons } : {}), ...wish }),
  oneRequest: (id: string) => call<RequestRow>('GET', `/requests/${id}`),
  /** Manager: send a failed request again. */
  retryRequest: (id: string) => call<RequestRow>('POST', `/requests/${id}/retry`),
  /** A title of the outside catalogue with its seasons (what the request sheet offers). */
  discoverDetail: (kind: 'movie' | 'tv', tmdbId: number) =>
    // With a Seerr behind it the card's fields stand beside the seasons, not under `card`.
    call<DetailAnswer>('GET', `/discover/${kind}/${tmdbId}`).then((d): DiscoverDetail => ({ ...d, card: { ...((d.card ?? d) as DiscoverCard), inLibrary: d.inLibrary ?? false }, inLibrary: d.inLibrary ?? false, seasonsHave: d.seasonsHave ?? [] })),
  /** The episodes of one season, in the library or not. */
  discoverSeason: (tmdbId: number, season: number) => call<{ episodes: SeasonEpisode[] }>('GET', `/discover/tv/${tmdbId}/season/${season}`).then((r) => r.episodes),
  /** What people who liked this title watch (TMDB's `similar` only compares genres and keywords); only the built-in service has them (404 with a Seerr). */
  discoverRecommended: (kind: 'movie' | 'tv', tmdbId: number) => call<{ results: DiscoverCard[] }>('GET', `/discover/${kind}/${tmdbId}/recommended`).then((r) => r.results),
  /** A person by TMDB's number with their titles; only the built-in service has them (404 with a Seerr). */
  discoverPerson: (id: number, signal?: AbortSignal) => call<PersonFilms>('GET', `/discover/person/${id}`, undefined, {}, signal),
  /** One page of a row; `service` narrows a popular one to a streaming service. Only the built-in service has rows (404 with a Seerr). */
  discoverRow: (id: string, q: { page?: number; service?: number; edition?: number } = {}) => call<DiscoverRow>('GET', `/discover/rows/${id}${qs(q)}`),
  /** The streaming services of the server's country, the best known first. */
  discoverServices: () => call<{ region: string; services: StreamService[] }>('GET', '/discover/services').then((r) => r.services),
  popular: (kind: 'movie' | 'tv') => call<{ results: DiscoverCard[] }>('GET', `/discover/popular${qs({ kind })}`).then((r) => r.results),
  /** Manager: let a waiting request through. */
  approve: (id: string, choices?: ApproveChoices) => call<RequestRow>('POST', `/requests/${id}/approve`, choices),
  /** Manager: say no; the reason (up to 300 characters) is shown to the person who asked. */
  decline: (id: string, reason?: string, block = false) => call<RequestRow>('POST', `/requests/${id}/decline`, { ...(reason ? { reason } : {}), ...(block ? { block: true } : {}) }),
  /** Manager: change a waiting request (409 once it is not waiting any more). */
  /** Manager: the live Radarr/Sonarr choices for approving or editing (no addresses, no keys). With a title or a request also what it gets without a choice. */
  arrOptions: (of?: { kind: 'movie' | 'tv'; tmdbId: number } | { request: string }) => call<{ services: ArrOption[] }>('GET', `/requests/arr-options${qs(!of ? {} : 'request' in of ? of : { kind: of.kind, tmdbId: of.tmdbId })}`).then((r) => r.services),
  editRequest: (id: string, b: RequestEdit) => call<RequestRow>('PUT', `/requests/${id}`, b),
  /** Admin: delete the request and its files (Radarr/Sonarr delete them). With `seasons` only those seasons of a show go. */
  deleteWithFiles: (id: string, seasons?: number[]) => call<{ deleted: boolean; requestRemoved: boolean }>('POST', `/requests/${id}/delete-files`, seasons && seasons.length > 0 ? { seasons } : undefined),
  withdraw: (id: string) => call<{ deleted: boolean }>('DELETE', `/requests/${id}`),
  /** The outside catalogue (Seerr/TMDB) for a search word: titles, and the people whose name was typed (a Seerr names none). */
  discoverSearch: (q: string, signal?: AbortSignal) => call<{ results: DiscoverCard[]; people?: FoundPerson[] }>('GET', `/discover/search${qs({ q })}`, undefined, {}, signal).then((r) => ({ results: r.results, people: r.people ?? [] })),
  trending: () => call<{ results: DiscoverCard[] }>('GET', '/discover/trending').then((r) => r.results)
};
