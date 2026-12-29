import { mount, unmount } from 'svelte';
import { musicTarget } from '../../api/identify';
import type { AlbumPage, ArtistPage } from '../../api/music';
import { t } from '../../i18n';
import type { MenuRow } from '../../parts/Menu.svelte';
import { stage } from '../../parts/stage';
import { session } from '../../state/session.svelte';
import FixTitle from '../FixTitle.svelte';
import MusicEditSheet from './MusicEditSheet.svelte';

/** What only an administrator finds in the menu of an album or an artist: the right entry of the catalogue, the tags. */
export function adminRows(d: AlbumPage | ArtistPage, changed: () => void): MenuRow[] {
  if (!session.user?.isAdmin) return [];
  const item = 'album' in d ? musicTarget('album', d.album.id, d.album.title, d.album.year) : musicTarget('artist', d.artist.id, d.artist.name);
  const edit =
    'album' in d
      ? { kind: 'album' as const, id: d.album.id, title: d.album.title, artist: d.album.artist?.name, year: d.album.year, genres: d.genres, tracks: d.tracks }
      : { kind: 'artist' as const, id: d.artist.id, title: d.artist.name, genres: d.genres };
  return [
    'line',
    { n: 'mag', label: t('Identifizieren'), pick: () => { const s = mount(FixTitle, { target: stage(), props: { mode: 'identify', item, changed, close: () => void unmount(s) } }); } },
    { n: 'pencil', label: t('Angaben bearbeiten'), pick: () => { const s = mount(MusicEditSheet, { target: stage(), props: { ...edit, changed, close: () => void unmount(s) } }); } }
  ];
}
