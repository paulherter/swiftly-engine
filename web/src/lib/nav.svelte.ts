// The areas of the app, once for the side bar and the phone's tab bar. Which ones show depends on the server and the person's rights.
import { page } from '$app/state';
import { resolve } from '$app/paths';
import { queryParam } from './format';
import { t } from './i18n';
import { booksFlag } from './state/books.svelte';
import { liveFlag } from './state/livetv.svelte';
import { features } from './state/features.svelte';
import { musicFlag } from './state/music.svelte';
import { photosFlag } from './state/photos.svelte';
import { requestsFlag } from './state/requests.svelte';
import type { SignName } from './parts/Sign.svelte';
import { section } from './state/section.svelte';

export type NavRow = { id: string; label: string; href: string; sign: SignName; /** the filled sign while the area is open */ lit?: SignName };

export function navRows(music: boolean): NavRow[] {
  if (music) {
    const rows: NavRow[] = [
      { id: '/music', label: t('Start'), href: resolve('/music'), sign: 'home', lit: 'homeF' },
      { id: '/music/library', label: t('Bibliothek'), href: resolve('/music/library'), sign: 'library' }
    ];
    if (musicFlag.wish) rows.push({ id: '/music/requests', label: t('Anfragen'), href: resolve('/music/requests'), sign: 'requests', lit: 'requestsF' });
    return rows;
  }
  const rows: (NavRow | false)[] = [
    { id: '/', label: t('Start'), href: resolve('/'), sign: 'home', lit: 'homeF' },
    { id: '/library/movies', label: t('Filme'), href: resolve('/library/[kind]', { kind: 'movies' }), sign: 'movies', lit: 'moviesF' },
    { id: '/library/series', label: t('Serien'), href: resolve('/library/[kind]', { kind: 'series' }), sign: 'series', lit: 'seriesF' },
    liveFlag.enabled && { id: '/livetv', label: t('Live TV'), href: resolve('/livetv'), sign: 'livetv', lit: 'livetvF' },
    requestsFlag.enabled && { id: '/requests', label: t('Anfragen'), href: resolve('/requests'), sign: 'requests', lit: 'requestsF' },
    photosFlag.available && { id: '/photos', label: t('Fotos'), href: resolve('/photos'), sign: 'image' },
    booksFlag.available && { id: '/books', label: t('Bücher'), href: resolve('/books'), sign: 'book' }
  ];
  return rows.filter((r): r is NavRow => !!r);
}

/** The page of a film or a series, here or outside: on a phone it has no bar of the areas, as in the app. */
export const onTitle = (): boolean => page.route.id === '/item/[id]' || page.route.id === '/requests/[kind]/[id]';

/** The music half is open: its own pages, and a search that was started there. */
export const inMusic = (): boolean => features.musicPages && ((page.route.id ?? '').startsWith('/music') || (page.route.id === '/search' && queryParam(page.url, 'in') === 'music'));

/** The search of one half. Which one stands in the address, so a reload, a bookmark and Back find the same search again. */
export function searchHref(music: boolean, text = ''): string {
  const q = [music && 'in=music', text && `q=${encodeURIComponent(text)}`].filter(Boolean).join('&');
  return resolve('/search') + (q ? `?${q}` : '');
}

/** What a page means for playing music: its own half, a page of the Player half (music stops there), or one that belongs to neither. */
export function musicPlace(): 'music' | 'player' | 'neutral' {
  const route = page.route.id ?? '';
  if (inMusic()) return 'music';
  return route === '/search' || route.startsWith('/settings') || route.startsWith('/connect') || route.startsWith('/admin') ? 'neutral' : 'player';
}

export function isOn(id: string): boolean {
  const route = page.route.id ?? '';
  const path = route === '/library/[kind]' ? `/library/${page.params.kind}` : route;
  if (id === '/' || id === '/music') return path === id;
  // Collections and playlists hang under the title of "Filme" and "Serien": the one they were opened from stays lit.
  const below = /^\/(collection|playlist)/.test(route);
  if (id === '/library/movies') return path === id || (below && section.kind !== 'series') || (route === '/item/[id]' && section.kind === 'movies');
  if (id === '/library/series') return path === id || ((below || route === '/item/[id]') && section.kind === 'series');
  if (id === '/music/library') return /^\/music\/(library|album|artist|playlist|liked|songs)/.test(path);
  return path.startsWith(id);
}
