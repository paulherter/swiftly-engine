// What a person may do with requests: the rights for films and series (Seerr's bits) and the ones for music as a few rows. Every
// right keeps its own ring in the sheet, so films and music can differ, and a row sends only what was flipped in it.
import type { QuotaDefaults, WishRights } from '../api/admin';
import { t } from '../i18n';
import { MUSIC, musicHas, type MusicRightsView } from '../music-rights';
import { RIGHTS, hasBits, noLimit, withBits } from './wish';

const mask = (id: (typeof RIGHTS)[number]['id']) => RIGHTS.find((r) => r.id === id)!.mask;
type Right = { id: string; music?: boolean; mask: number; label: string; /** its name where there is no music beside it */ alone?: string };
export type Row = 'allowed' | 'auto' | 'others';
const rights = (row: Row): Right[] =>
  ({
    allowed: [
      { id: 'request', mask: mask('request'), label: t('Filme und Serien') },
      { id: '4k', mask: mask('request4k'), label: t('In 4K') },
      { id: 'music', music: true, mask: MUSIC.request, label: t('Musik') }
    ],
    auto: [
      { id: 'auto', mask: mask('autoApprove'), label: t('Filme und Serien') },
      { id: 'music', music: true, mask: MUSIC.autoApprove, label: t('Musik') }
    ],
    others: [
      { id: 'view', mask: mask('view'), label: t('Filme und Serien: sehen'), alone: t('Sehen') },
      { id: 'manage', mask: mask('manage'), label: t('Filme und Serien: verwalten'), alone: t('Verwalten') },
      { id: 'viewMusic', music: true, mask: MUSIC.view, label: t('Musik: sehen'), alone: t('Sehen') },
      { id: 'manageMusic', music: true, mask: MUSIC.manage, label: t('Musik: verwalten'), alone: t('Verwalten') }
    ]
  })[row];

/** The two numbers of a person; null = that half is not there. */
export type Perms = { film: number | null; music: number | null };
const there = (row: Row, p: Perms) => rights(row).filter((r) => (r.music ? p.music : p.film) !== null);
const has = (r: Right, p: Perms) => (r.music ? musicHas(p.music ?? 0, r.mask) : hasBits(p.film ?? 0, r.mask));

export const options = (row: Row, p: Perms): [string, string][] => there(row, p).map((r) => [r.id, (p.film === null || p.music === null) && r.alone ? r.alone : r.label]);
export const chosen = (row: Row, p: Perms): string[] => there(row, p).filter((r) => has(r, p)).map((r) => r.id);
/** What stands on the right of a row. */
export function word(row: Row, p: Perms): string {
  const [all, on] = [options(row, p), chosen(row, p)];
  if (!on.length) return t('Aus');
  if (row !== 'others') return on.length === all.length ? t('Alles') : all.filter(([id]) => on.includes(id)).map(([, name]) => name).join(', ');
  const half = (id: string) => all.filter(([x]) => x.startsWith(id)).every(([x]) => on.includes(x));
  return on.some((x) => x.startsWith('manage')) ? (half('manage') ? t('Verwalten') : t('Teilweise')) : half('view') ? t('Sehen') : t('Teilweise');
}
/** The same on the page of the person, where the name of the row needs the room. */
export function allowedShort(p: Perms): string {
  const [all, on] = [options('allowed', p).length, chosen('allowed', p).length];
  return on && on < all ? t('{n} von {total}', { n: on, total: all }) : word('allowed', p);
}
/** The numbers after the sheet: only bits that were flipped in it change, and a half without a change is not there. */
export function after(row: Row, p: Perms, now: string[]): { film?: number; music?: number } {
  const next = { ...p };
  for (const r of there(row, p)) {
    if (has(r, p) === now.includes(r.id)) continue;
    const key = r.music ? 'music' : 'film';
    next[key] = withBits(next[key]!, r.mask, now.includes(r.id)) >>> 0;
  }
  return { ...(next.film !== p.film && { film: next.film! }), ...(next.music !== p.music && { music: next.music! }) };
}

type Film = Pick<WishRights, 'quotaInherit' | 'quotaMovies' | 'quotaSeries' | 'quotaSeasons' | 'quotaDays'>;
type Albums = Pick<MusicRightsView, 'quotaInherit' | 'quotaAlbums' | 'quotaDays'>;
export type Limit = 'all' | 'none' | 'own';
/** One word for both halves; where they say different things it is an own limit. */
export function limitOf(film: Film | null, music: Albums | null): Limit {
  const half = [film && (film.quotaInherit ? 'all' : noLimit(film) ? 'none' : 'own'), music && (music.quotaInherit ? 'all' : music.quotaAlbums == null ? 'none' : 'own')].filter((x): x is Limit => !!x);
  return half.every((x) => x === half[0]) ? (half[0] ?? 'all') : 'own';
}
/** In the sheet: a field that follows the limit of everybody. */
export const AS_ALL = '=';
/** Whether the two halves count over different times: then each has a field of its own. */
export const twoSpans = (film: Film | null, music: Albums | null): boolean => !!film && !!music && !film.quotaInherit && !music.quotaInherit && film.quotaDays !== music.quotaDays;

type Base = { film: QuotaDefaults | null; music: { albums: number | null; days: number } | null };
/** What the sheet sends. A half nobody touched is left out: it stays as it is, also when it follows everybody. */
export function limitAfter(v: Record<string, string>, film: Film | null, music: Albums | null, base: Base): { film?: Omit<Film, 'quotaInherit'> & { quotaInherit: boolean }; music?: Albums } {
  const num = (s: string, all: number | null | undefined) => (s === AS_ALL ? (all ?? null) : s === '' ? null : Number(s));
  const out: ReturnType<typeof limitAfter> = {};
  const days = Number(v.days);
  if (film) {
    const keys = [v.movies, v.series, v.seasons];
    if (keys.every((x) => x === AS_ALL)) {
      if (!film.quotaInherit) out.film = { ...film, quotaInherit: true };
    } else {
      const next = { quotaInherit: false, quotaMovies: num(v.movies, base.film?.movies), quotaSeries: num(v.series, base.film?.series), quotaSeasons: num(v.seasons, base.film?.seasons), quotaDays: days };
      if (film.quotaInherit || (Object.keys(next) as (keyof typeof next)[]).some((k) => (next[k] ?? null) !== (film[k] ?? null))) out.film = next;
    }
  }
  if (music) {
    if (v.albums === AS_ALL) {
      if (!music.quotaInherit) out.music = { ...music, quotaInherit: true };
    } else {
      const next = { quotaInherit: false, quotaAlbums: num(v.albums, null), quotaDays: Number(v.musicDays ?? v.days) };
      if (music.quotaInherit || next.quotaAlbums !== (music.quotaAlbums ?? null) || next.quotaDays !== music.quotaDays) out.music = next;
    }
  }
  return out;
}
