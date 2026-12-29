// A person of the outside catalogue: who is meant by a search, which titles are theirs, and whether somebody in the library is the same person.
import type { DiscoverCard, Item, Person, PersonFilms, TitlePerson } from './api/types';
import { duration } from './format';
import { t } from './i18n';

const words = (s: string): string[] => s.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);
const plain = (s: string): string => words(s).join(' ');

/** Is this person meant? Every typed word is a whole word of the name, only the last of several may be unfinished (`name_fits` in engine-requests). */
export function nameFits(typed: string, name: string): boolean {
  const all = words(typed);
  const has = words(name);
  const last = all.pop();
  if (!last) return false;
  if (!all.length) return [...last].length >= 3 && has.includes(last);
  return all.every((w) => has.includes(w)) && has.some((w) => w.startsWith(last));
}
export const sameName = (a: string, b: string): boolean => plain(a) === plain(b);

const keyOf = (c: Pick<DiscoverCard, 'kind' | 'tmdbId'>) => `${c.kind}${c.tmdbId}`;
/** Every title of a person once: what they are known for first (a director's films before a visit in front of the camera). */
export function filmsOf(p: PersonFilms): DiscoverCard[] {
  const seen = new Set<string>();
  const off = p.person.knownFor && p.person.knownFor !== 'Acting';
  return (off ? [...p.crew, ...p.cast] : [...p.cast, ...p.crew]).filter((c) => !seen.has(keyOf(c)) && !!seen.add(keyOf(c)));
}

/** Newest first, as in the Player (live_person.rs: ProductionYear descending); the engine sends them by name. */
export const newestFirst = (c: Item[]): Item[] => [...c].sort((a, b) => (b.year ?? 0) - (a.year ?? 0) || a.sortTitle.localeCompare(b.sortTitle));

/** A title of the library and one of the catalogue are the same: name and kind, the year may be one apart (festival and cinema). */
const same = (i: Pick<Item, 'kind' | 'title' | 'year'>, c: DiscoverCard): boolean =>
  (c.kind === 'tv') === (i.kind === 'series') && sameName(i.title, c.title) && (!i.year || !c.year || Math.abs(i.year - c.year) <= 1);

/** Of `cards` those that are not on the server, neither by the server's word nor beside `own`. */
export const notHere = (cards: DiscoverCard[], own: Item[]): DiscoverCard[] => cards.filter((c) => !c.inLibrary && !own.some((i) => same(i, c)));
/** Of `cards` those the server has although none of `own` shows them. */
export const hereToo = (cards: DiscoverCard[], own: Item[]): DiscoverCard[] => cards.filter((c) => c.inLibrary && !own.some((i) => same(i, c)));
/** Two people with one name are one when they made a title together with themselves: only for a library person without a number. */
export const shareTitle = (own: Item[], cards: DiscoverCard[]): boolean => own.some((i) => cards.some((c) => same(i, c)));

/** The people of a title of the catalogue as the cast rail takes them. */
export const outsideCast = (people: TitlePerson[] | undefined): Person[] => (people ?? []).map((p) => ({ id: String(p.id), name: p.name, kind: p.kind, ...(p.role ? { role: p.role } : {}), profile: p.profile ?? null, outside: true }));

/** The line under the title like on the page of a title that is here: year · minutes or seasons · two genres. Without minutes, seasons and genres the kind stands there. */
export function outsideLine(kind: 'movie' | 'tv', year: number | null | undefined, d: { runtimeMinutes?: number; genres?: string[] }, seasons: number): string {
  const long = kind === 'tv' ? (seasons ? t(seasons === 1 ? '{n} Staffel' : '{n} Staffeln', { n: seasons }) : '') : duration((d.runtimeMinutes ?? 0) * 60_000);
  const genres = (d.genres ?? []).slice(0, 2).join(', ');
  const word = kind === 'tv' ? t('Serie') : t('Film');
  return [year, long || (genres ? '' : word), genres].filter(Boolean).join(' · ');
}
