// The titles of a library whose files are gone: how many, what one row says, and where the warning leads.
import type { MissingTitle } from '../api/admin';
import { count } from '../format';
import { lang, t } from '../i18n';
import { titleCount } from '../list-rules';
import type { SignName } from '../parts/Sign.svelte';
import { episodesText } from '../requests';

export const missingCount = (n: number): string => (n === 1 ? t('1 fehlender Titel') : t('{n} fehlende Titel', { n: count(n) }));

export function missingSign(kind: string): SignName {
  if (['series', 'season', 'episode'].includes(kind)) return 'series';
  if (['artist', 'album', 'track'].includes(kind)) return 'music';
  if (kind.startsWith('photo')) return 'image';
  return kind.endsWith('book') ? 'book' : 'movies';
}

const day = new Intl.DateTimeFormat(lang, { dateStyle: 'medium' });

/** What it belongs to, since when it is missing, and what is lost with it. */
export function missingLine(x: MissingTitle): string {
  const parts = x.kind === 'series' || x.kind === 'season' ? episodesText(x.parts) : titleCount(x.parts);
  return [
    x.within,
    x.year,
    x.parts ? parts : '',
    t('fehlt seit {date}', { date: day.format(x.missingSince) }),
    x.edited ? t('von Hand geändert') : '',
    x.collected ? t('in einer Sammlung') : ''
  ].filter(Boolean).join(' · ');
}

/** The library the warning is about (`named`), else the one most titles are missing from; '' = none is missing any more. */
export function mostMissing(libraries: { id: string; total: number }[], named?: string): string {
  const [first] = libraries.filter((l) => l.total > 0).sort((a, b) => Number(b.id === named) - Number(a.id === named) || b.total - a.total);
  return first?.id ?? '';
}
