// The groups of titles that can hide while they have no age. Music and books only where they are to be seen.
import { t } from '../i18n';
import type { SignName } from '../parts/Sign.svelte';
import { musicFlag } from '../state/music.svelte';
import { shelvesInBrowser } from '../state/shelves';

export const unratedGroups = (): [string, SignName, string][] => [
  ['Movie', 'movies', t('Filme')],
  ['Series', 'series', t('Serien')],
  ...(musicFlag.available ? [['Music', 'music', t('Musik')] as [string, SignName, string]] : []),
  ...(shelvesInBrowser ? [['Book', 'book', t('Bücher')] as [string, SignName, string]] : []),
  ['Trailer', 'film2', t('Trailer')],
  ['LiveTvChannel', 'livetv', t('Sender')],
  ['LiveTvProgram', 'cal', t('Sendungen')],
  ['Other', 'block', t('Sonstiges')]
];
