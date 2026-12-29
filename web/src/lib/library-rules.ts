// What a library page asks the engine for. The engine orders and filters (`GET /items?sort=&order=&begun=&played=`), so a
// page of 100 titles is right at once and a big library never has to be loaded whole.
// Words: JellyfinKit/Library.swift (Sorting, LibraryFilter); areas: swiftly-playback/src/section_offering.rs (SectionOffering).
import type { ItemsQuery } from './api/types';
import { t } from './i18n';

export type Sorting = 'name' | 'latest' | 'rating' | 'year';
export const SORTINGS: Sorting[] = ['latest', 'name', 'rating', 'year'];
export const sortLabel = (s: Sorting): string => ({ name: t('Name'), latest: t('Zuletzt'), rating: t('Bewertung'), year: t('Jahr') })[s];

export type LibraryFilter = 'all' | 'begun' | 'watchlist' | 'unwatched';
export const FILTERS: LibraryFilter[] = ['all', 'begun', 'unwatched', 'watchlist'];
export const filterLabel = (f: LibraryFilter): string => ({ all: t('Alle'), begun: t('Angefangen'), watchlist: t('Merkliste'), unwatched: t('Ungesehen') })[f];

export type Wish = { sort: Sorting; /** the other way round */ turned: boolean; filter: LibraryFilter; /** one genre; it takes the place of the filter */ genre: string };

/** Names run from A, everything else from the newest or best: nobody wants the oldest first for "Zuletzt" (Sorting.bearing). */
export function wishQuery(w: Wish): Pick<ItemsQuery, 'sort' | 'order' | 'genre' | 'begun' | 'played' | 'favorite'> {
  const up = (w.sort === 'name') !== w.turned;
  const own = w.genre ? { genre: w.genre } : { all: {}, begun: { begun: true }, unwatched: { played: false }, watchlist: { favorite: true } }[w.filter];
  return { sort: w.sort, ...(w.turned ? { order: up ? ('asc' as const) : ('desc' as const) } : {}), ...own };
}

/** The A-Z strip counts in the order of the names, over all titles or one genre. */
export const lettersFit = (w: Wish): boolean => w.sort === 'name' && !w.turned && (w.filter === 'all' || !!w.genre);

/**
 * What the title menu offers (SectionOffering.entries, swiftly-playback/src/section_offering.rs): its own kind always, Sammlungen and
 * Wiedergabelisten only when there is something in them. TODO(engine-field): the Player counts per art (movies / tvshows);
 * the web pages for collections and playlists are not split by art yet, so the counts are for the whole server.
 */
export type Area = 'movies' | 'series' | 'collections' | 'playlists';
export function offeredAreas(root: 'movies' | 'series', o: { collections: number; playlists: number }): Area[] {
  const list: Area[] = [root];
  if (o.collections > 0) list.push('collections');
  if (o.playlists > 0) list.push('playlists');
  return list;
}
