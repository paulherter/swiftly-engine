import { v1 } from '../../api/client';
import type { TrackRow } from '../../api/music';
import { t } from '../../i18n';
import { playable } from '../../music-rules';
import { toast } from '../../parts/toast';
import { music } from '../../state/music-player.svelte';

/** Plays a page's songs from the start, or mixed; what this browser cannot play stays out. `rest`: the songs behind those, when the page
 *  shows only a part. They follow; mixed, everything is mixed together. */
export function playAll(tracks: TrackRow[], source: string, shuffle = false, rest?: () => Promise<TrackRow[]>) {
  if (shuffle && rest) return void fetchAndPlay(rest().then((r) => [...tracks, ...r]), source, true);
  const can = tracks.filter(playable);
  if (!can.length) return void toast(t('Dieser Browser spielt davon nichts ab'), 'warn');
  if (shuffle) music.shuffleTracks(can, source);
  else music.playTracks(can, 0, false, source);
  if (rest) follow(rest);
}
/** The rest of a list that has just started. */
export const follow = (rest: () => Promise<TrackRow[]>) =>
  void music.followWith(rest().then((l) => l.filter(playable))).catch(() => void toast(t('Nur ein Teil der Playlist ist in der Warteschlange'), 'warn'));
/** The same for songs that are fetched first. */
export const fetchAndPlay = (list: Promise<TrackRow[]>, source: string, shuffle = false) =>
  music.playWhenHere(list.then((l) => l.filter(playable)), shuffle, source).catch(() => void toast(t('Das hat nicht geklappt'), 'warn'));
export const albumTracks = (id: string) => v1.musicAlbum(id).then((a) => a.tracks);
export const artistTracks = (id: string) => v1.musicTracks({ artistId: id, limit: 200 }).then((p) => p.items);
export const playlistTracks = (id: string) => v1.musicPlaylist(id).then((p) => p.tracks);
