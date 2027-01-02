// The libraries in the settings: their sign, what is in them, and the languages and countries for the infos.
import type { AdminLibrary } from '../api/admin';
import { count } from '../format';
import { lang, t } from '../i18n';
import { titleCount } from '../list-rules';
import type { SignName } from '../parts/Sign.svelte';

export const librarySign = (kind: string): SignName => (kind === 'shows' || kind === 'series' ? 'series' : kind === 'music' ? 'music' : kind === 'videos' ? 'film2' : kind === 'movies' ? 'movies' : 'folder');

export function libraryLine(l: Pick<AdminLibrary, 'kind' | 'count'>): string {
  if (l.count === 0) return t('Noch leer');
  const n = count(l.count);
  const one = l.count === 1;
  switch (l.kind) {
    case 'movies': return one ? t('1 Film') : t('{n} Filme', { n });
    case 'shows':
    case 'series': return one ? t('1 Serie') : t('{n} Serien', { n });
    case 'music': return one ? t('1 Album') : t('{n} Alben', { n });
    case 'videos': return one ? t('1 Video') : t('{n} Videos', { n });
    default: return titleCount(l.count);
  }
}

/** What went wrong with the last look into its folders; '' = nothing. Its titles stay in the count. */
export const libraryTrouble = (l: Pick<AdminLibrary, 'scanState'>): string => (l.scanState === 'offline' ? t('Ordner nicht erreichbar') : l.scanState === 'failed' ? t('Einlesen fehlgeschlagen') : '');

const known = (type: 'language' | 'region', code: string): string => {
  try {
    return new Intl.DisplayNames([lang], { type }).of(code) ?? code;
  } catch {
    return code;
  }
};
/** The offered values, and the saved one when it is another ("nl" from an older setup). '' = as the server. */
export function infoChoices(type: 'language' | 'region', saved: string | undefined): [string, string][] {
  const offered = type === 'language' ? ['de', 'en', 'fr', 'es'] : ['DE', 'AT', 'CH', 'GB', 'US'];
  const codes = saved && !offered.includes(saved) ? [...offered, saved] : offered;
  return [['', t('Automatisch')], ...codes.map((c): [string, string] => [c, known(type, c)])];
}

type Files = { nfoRead: boolean; nfoWrite: boolean };
/** The files with infos beside the films as one choice. "Nur schreiben" is offered only where it was set before. */
export type Nfo = 'read' | 'both' | 'write' | 'off';
export const nfoOf = (o: Files): Nfo => (o.nfoRead ? (o.nfoWrite ? 'both' : 'read') : o.nfoWrite ? 'write' : 'off');
export const nfoPatch = (v: Nfo): Files => ({ nfoRead: v === 'read' || v === 'both', nfoWrite: v === 'write' || v === 'both' });
export const nfoChoices = (o: Files): [Nfo, string][] => [['read', t('Lesen')], ['both', t('Lesen und schreiben')], ...(nfoOf(o) === 'write' ? [['write', t('Nur schreiben')] as [Nfo, string]] : []), ['off', t('Aus')]];

/** What is made ahead for playing. */
export const PREPARED = ['trickplay', 'chapterImages', 'introDetection'] as const;
export type Prepared = (typeof PREPARED)[number];
const AHEAD: Record<Prepared, () => string> = { trickplay: () => t('Vorschau beim Spulen'), chapterImages: () => t('Kapitelbilder'), introDetection: () => t('Intro und Abspann') };
export const preparedList = (): [Prepared, string][] => PREPARED.map((k) => [k, AHEAD[k]()]);
export function preparedWord(o: Record<Prepared, boolean>): string {
  const on = PREPARED.filter((k) => o[k]);
  return on.length === PREPARED.length ? t('Alles') : on.length === 0 ? t('Nichts') : on.length === 1 ? AHEAD[on[0]!]() : t('{n} von {total}', { n: on.length, total: PREPARED.length });
}
/** Only what was flipped. */
export const preparedPatch = (o: Record<Prepared, boolean>, now: Prepared[]): Partial<Record<Prepared, boolean>> => Object.fromEntries(PREPARED.filter((k) => o[k] !== now.includes(k)).map((k) => [k, now.includes(k)]));

/** The set values behind "Genauer einstellen"; null = automatic. */
export const libraryDetails = (o: { watch: boolean; country?: string }): (string | false | null)[] => [o.watch ? null : false, o.country || null];
