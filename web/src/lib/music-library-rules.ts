// The library of the music half as one list (app: swiftly-music-vm/library_page.rs): playlists and albums in the chosen order, the artists after them.
import type { AlbumCard, ArtistCard, MusicCover, PlaylistCard } from './api/music';
import { t } from './i18n';

export type LibKind = 'playlist' | 'album' | 'artist';
export type LibOrder = 'newest' | 'alpha';
export interface LibRow { kind: LibKind; id: string; name: string; line: string; cover?: MusicCover; /** what the order compares */ date: number; key: string }

export const songCount = (n: number): string => (n === 1 ? t('1 Song') : t('{n} Songs', { n }));
export const playlistRow = (p: PlaylistCard): LibRow => ({ kind: 'playlist', id: p.id, name: p.name, line: songCount(p.trackCount), cover: p.cover, date: p.updatedAt, key: p.name.toLowerCase() });
export const albumRow = (a: AlbumCard): LibRow => ({ kind: 'album', id: a.id, name: a.title, line: a.artist?.name ?? '', cover: a.cover, date: a.addedAt, key: a.sortTitle });
export const artistRow = (a: ArtistCard): LibRow => ({ kind: 'artist', id: a.id, name: a.name, line: t('Künstler'), cover: a.cover, date: a.addedAt, key: a.sortName });

const before = (a: LibRow, b: LibRow, order: LibOrder) => (order === 'newest' ? a.date >= b.date : a.key.localeCompare(b.key) <= 0);

/**
 * Playlists (all there) between the albums (page by page, in the server's order). While more albums follow, only what can no longer
 * change its place is given: a playlist that belongs behind the last loaded album waits, so no row ever jumps in above the reader.
 */
export function mixed(playlists: LibRow[], albums: LibRow[], more: boolean, order: LibOrder): LibRow[] {
  const lists = [...playlists].sort((a, b) => (order === 'newest' ? b.date - a.date : a.key.localeCompare(b.key)));
  const out: LibRow[] = [];
  let i = 0;
  for (const a of albums) {
    while (i < lists.length && before(lists[i], a, order)) out.push(lists[i++]);
    out.push(a);
  }
  return more ? out : [...out, ...lists.slice(i)];
}
