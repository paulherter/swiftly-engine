import { v1 } from '../../api/client';
import type { TrackRow } from '../../api/music';
import { t } from '../../i18n';
import { playable } from '../../music-rules';
import { toast } from '../../parts/toast';
import { music } from '../../state/music-player.svelte';

/** Plays a page's songs from the start, or mixed; what this browser cannot play stays out. */
export function playAll(tracks: TrackRow[], source: string, shuffle = false) {
  const can = tracks.filter(playable);
  if (!can.length) return void toast(t('Dieser Browser spielt davon nichts ab'), 'warn');
  if (shuffle) music.shuffleTracks(can, source);
  else music.playTracks(can, 0, false, source);
}
/** The same for songs that are fetched first. */
export const fetchAndPlay = (list: Promise<TrackRow[]>, source: string, shuffle = false) =>
  music.playWhenHere(list.then((l) => l.filter(playable)), shuffle, source).catch(() => void toast(t('Das hat nicht geklappt'), 'warn'));
export const albumTracks = (id: string) => v1.musicAlbum(id).then((a) => a.tracks);
export const artistTracks = (id: string) => v1.musicTracks({ artistId: id, limit: 200 }).then((p) => p.items);
export const playlistTracks = (id: string) => v1.musicPlaylist(id).then((p) => p.tracks);
