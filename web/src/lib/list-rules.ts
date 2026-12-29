// What a collection and a playlist say about themselves.
import type { Item } from './api/types';
import type { SeriesRef } from './home-rules';
import { episodeCode } from './home-rules';
import { heroPicture } from './detail-rules';
import { count, duration } from './format';
import { t } from './i18n';

/** "1 Titel", "4 Titel": its own words for one, English needs them. */
export const titleCount = (n: number): string => (n === 1 ? t('{one} Titel', { one: 1 }) : t('{n} Titel', { n: count(n) }));

/** "4 Filme · 2008 bis 2020"; with anything but films in it "4 Titel". */
export function collectionLine(items: Item[], total: number): string {
  if (!total) return t('Noch leer');
  const films = items.every((i) => i.kind === 'movie');
  const years = items.map((i) => i.year).filter((y): y is number => !!y);
  const [from, to] = [Math.min(...years), Math.max(...years)];
  return [films ? (total === 1 ? t('{n} Film', { n: 1 }) : t('{n} Filme', { n: count(total) })) : titleCount(total), !years.length ? '' : from === to ? String(from) : t('{from} bis {to}', { from, to })].filter(Boolean).join(' · ');
}

/** "3 Titel · 37 Min." */
export const playlistLine = (items: Item[]): string =>
  items.length ? [titleCount(items.length), duration(items.reduce((s, i) => s + (i.runtimeMs ?? 0), 0))].filter(Boolean).join(' · ') : t('Noch leer');

/** The line under a title in a playlist: "2012 · 12 Min.", an episode "Pepper&Carrot · S1 · F4 · 4 Min.". */
export const rowLine = (i: Item, series?: SeriesRef): string => [...(i.kind === 'episode' ? [series?.title, episodeCode(i)] : [i.year]), duration(i.runtimeMs)].filter(Boolean).join(' · ');

/** The picture for the head of the page: the first wide one, else the first poster. */
export function wideOf(items: { id: string; rev: number; images?: Item['images'] }[]): { id: string; kind: 'backdrop' | 'primary'; rev: number; color?: string } | null {
  const of = (kind: 'backdrop' | 'primary') => items.find((i) => i.images?.[kind]);
  const it = of('backdrop') ?? of('primary');
  const kind = it && heroPicture(it.images);
  return it && kind ? { id: it.id, kind, rev: it.rev, color: it.images?.[kind]?.color } : null;
}
