import type { DiscoverCard, DiscoverItem, RequestRow } from './api/types';

/** A row of the catalogue as far as it was read; `next` is the page where it goes on, `edition` the state of the list it belongs to. */
export interface FoundList { items: DiscoverCard[]; next: number | null; edition?: number }

const same = (a: Pick<DiscoverCard, 'kind' | 'tmdbId'>, b: { kind: string; tmdbId: number }) => a.kind === b.kind && a.tmdbId === b.tmdbId;
const STATES = { pending: 'pending', requested: 'approved', partial: 'partially_available' } as const;

/** A tile of `GET /discover/rows/{id}` as the title every other page knows; music has no number here. */
export function cardOf(i: DiscoverItem): DiscoverCard | null {
  if ((i.kind !== 'movie' && i.kind !== 'tv') || !i.tmdbId) return null;
  const state = i.status in STATES ? STATES[i.status as keyof typeof STATES] : null;
  return { kind: i.kind, tmdbId: i.tmdbId, title: i.title, year: i.year, poster: i.poster, inLibrary: i.status === 'available', onWatchlist: i.onWatchlist, request: state ? { id: i.requestId, state, notOut: i.notOut } : null };
}

/** The next page behind what is there; a title that moved in between does not stand there twice. */
export const longer = (was: FoundList, page: FoundList): FoundList => ({ ...page, items: [...was.items, ...page.items.filter((c) => !was.items.some((w) => same(w, c)))] });

const GOING = ['pending', 'approved', 'processing'];
const newest = (l: RequestRow[]): RequestRow | undefined => l.reduce<RequestRow | undefined>((a, b) => (!a || b.createdAt > a.createdAt ? b : a), undefined);
/** The title with where it stands right now: the requests of the page are newer than a row that knows of one. `gone`: requests taken
 *  back since, `news`: requests that changed since, by number. One that ended long ago says nothing: its title may be deleted. */
export function standing(c: DiscoverCard, asked: RequestRow[], gone: string[] = [], news: Record<string, RequestRow> = {}): DiscoverCard {
  const mine = (l: RequestRow[]) => l.filter((r) => !r.is4k && same(c, r) && !gone.includes(r.id));
  const changed = mine(Object.values(news));
  const all = [...mine(asked).filter((r) => !news[r.id]), ...changed];
  const going = newest(all.filter((r) => GOING.includes(r.state)));
  if (going) return { ...c, request: going };
  const was = c.request;
  const last = newest([...changed, ...(was ? all.filter((r) => !was.id || r.id === was.id) : [])]);
  if (last?.state === 'partially_available') return { ...c, request: last };
  if (last) return { ...c, inLibrary: last.state === 'available' || (c.inLibrary && !was), request: null };
  return was?.id && gone.includes(was.id) ? { ...c, request: null } : c;
}
