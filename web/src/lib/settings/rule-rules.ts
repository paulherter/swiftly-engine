// The rules for requests: "for these people, genres, languages or keywords take this profile, folder and tags".
import type { ArrService, OverrideRule } from '../api/admin';
import { t } from '../i18n';

// TMDB's genre ids are fixed; the names are what the person reads.
const MOVIES: [number, string][] = [
  [28, 'Action'], [12, 'Abenteuer'], [16, 'Animation'], [35, 'Komödie'], [80, 'Krimi'], [99, 'Dokumentarfilm'],
  [18, 'Drama'], [10751, 'Familie'], [14, 'Fantasy'], [36, 'Historie'], [27, 'Horror'], [10402, 'Musik'],
  [9648, 'Mystery'], [10749, 'Liebesfilm'], [878, 'Science-Fiction'], [53, 'Thriller'], [10752, 'Kriegsfilm'], [37, 'Western']
];
const SHOWS: [number, string][] = [
  [10759, 'Action & Abenteuer'], [16, 'Animation'], [99, 'Dokumentarfilm'], [18, 'Drama'], [10751, 'Familie'], [10762, 'Kinder'],
  [35, 'Komödie'], [10768, 'Krieg & Politik'], [80, 'Krimi'], [9648, 'Mystery'], [10763, 'Nachrichten'], [10764, 'Reality'],
  [10765, 'Sci-Fi & Fantasy'], [10766, 'Soap'], [10767, 'Talk'], [37, 'Western']
];
const LANGS: [string, string][] = [
  ['en', 'Englisch'], ['de', 'Deutsch'], ['ja', 'Japanisch'], ['ko', 'Koreanisch'], ['zh', 'Chinesisch'], ['fr', 'Französisch'],
  ['es', 'Spanisch'], ['it', 'Italienisch'], ['tr', 'Türkisch'], ['hi', 'Hindi'], ['ru', 'Russisch'], ['sv', 'Schwedisch']
];
/** What is offered, and whatever else is already chosen: nothing chosen is ever out of sight. */
const withSaved = <V extends string | number>(list: [V, string][], saved: V[]): [V, string][] => [...list.map(([v, name]): [V, string] => [v, t(name)]), ...saved.filter((s) => !list.some(([v]) => v === s)).map((s): [V, string] => [s, String(s)])];
export function genreRows(kind: OverrideRule['kind'], saved: number[]): [number, string][] {
  const list = kind === 'tv' ? SHOWS : MOVIES;
  const other = (kind === 'tv' ? MOVIES : SHOWS).filter(([id]) => saved.includes(id) && !list.some(([v]) => v === id));
  return withSaved([...list, ...other], saved);
}
export const languageRows = (saved: string[]): [string, string][] => withSaved(LANGS, saved);

/** Numbers of TMDB's keywords out of what was typed; null when something else is in it. */
export function keywordsOf(typed: string): number[] | null {
  const parts = typed.split(/[,\s]+/).filter(Boolean);
  return parts.every((k) => /^\d{1,9}$/.test(k)) ? [...new Set(parts.map(Number))] : null;
}

export const newRule = (n: number): OverrideRule => ({ name: t('Regel {n}', { n }), enabled: true, kind: 'movie', users: [], genres: [], languages: [], keywords: [], profileId: null, rootFolder: null, tags: [] });
/** The server takes a rule only with a condition and with something it changes. */
export const isWhole = (r: OverrideRule): boolean => !!r.name.trim() && !!(r.users.length || r.genres.length || r.languages.length || r.keywords.length) && (r.profileId != null || r.rootFolder != null || r.tags.length > 0);

/** The connection such a request goes to: its profiles, folders and tags are the ones to choose from. */
export function serviceOf<S extends Pick<ArrService, 'kind' | 'is4k' | 'isDefault'>>(r: Pick<OverrideRule, 'kind' | 'is4k'>, all: S[]): S | undefined {
  const kind = r.kind === 'tv' ? 'sonarr' : 'radarr';
  const fit = all.filter((s) => s.kind === kind).sort((a, b) => Number(b.isDefault) - Number(a.isDefault));
  // A rule for both versions takes what there is.
  return fit.find((s) => s.is4k === (r.is4k ?? false)) ?? (r.is4k == null ? fit[0] : undefined);
}

export function ruleLine(r: OverrideRule, people: [string, string][]): string {
  const who = [
    ...r.users.map((u) => people.find(([id]) => id === u)?.[1] ?? t('Unbekannt')),
    ...genreRows(r.kind, r.genres).filter(([id]) => r.genres.includes(id)).map(([, name]) => name),
    ...languageRows(r.languages).filter(([c]) => r.languages.includes(c)).map(([, name]) => name),
    ...r.keywords.map((k) => t('Stichwort {n}', { n: k }))
  ];
  return [r.kind === 'tv' ? t('Serien') : r.kind === 'movie' ? t('Filme') : t('Filme und Serien'), r.is4k ? '4K' : '', who.join(', ')].filter(Boolean).join(' · ');
}
