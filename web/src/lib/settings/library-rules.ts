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
