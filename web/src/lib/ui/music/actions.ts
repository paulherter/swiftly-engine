import { v1 } from '../../api/client';
import type { TrackRow } from '../../api/music';
import { t } from '../../i18n';
import { playable } from '../../music-rules';
import { toast } from '../../parts/toast';
import { music } from '../../state/music-player.svelte';

/** A list to play: the songs it starts with, and how the others behind them are fetched once it runs. */
export type SongList = { first: () => Promise<TrackRow[]>; rest?: (first: TrackRow[]) => Promise<TrackRow[]> };
const START = 30;
const MOST = 200;

/** Plays a page's songs from the start, or mixed; what this browser cannot play stays out. `rest`: the songs behind those, when the page
 *  shows only a part. They follow; mixed, everything is mixed together. */
export const playAll = (tracks: TrackRow[], source: string, shuffle = false, rest?: () => Promise<TrackRow[]>) => void fetchAndPlay({ first: async () => tracks, rest }, source, shuffle);
/** The rest of a list that has just started. */
export const follow = (rest: () => Promise<TrackRow[]>) =>
  void music.followWith(rest().then((l) => l.filter(playable))).catch(() => void toast(t('Nur ein Teil der Songs ist in der Warteschlange'), 'warn'));
/** The same for songs that are fetched first: the button is busy at once, the first ones play, the others follow. */
export async function fetchAndPlay(list: SongList, source: string, shuffle = false): Promise<void> {
  let first: TrackRow[] = [];
  const get = async () => {
    first = await list.first();
    const can = first.filter(playable);
    // None of the first ones plays here: one of the others may.
    return can.length || !list.rest || !first.length ? can : (await list.rest(first)).filter(playable);
  };
  try {
    const was = await music.playWhenHere(get, { source, shuffle });
    if (was === 'nothing') void toast(first.length ? t('Dieser Browser spielt davon nichts ab') : t('Hier gibt es noch nichts zum Abspielen'), 'warn');
    if (was === 'started' && list.rest && first.some(playable)) follow(() => list.rest!(first));
  } catch {
    void toast(t('Das hat nicht geklappt'), 'warn');
  }
}
const tracksOf = (q: Parameters<typeof v1.musicTracks>[0]): SongList => {
  let cursor: string | undefined;
  return {
    first: () => v1.musicTracks({ ...q, limit: START }).then((p) => ((cursor = p.nextCursor ?? undefined), p.items)),
    rest: async () => (cursor ? (await v1.musicTracks({ ...q, cursor, limit: MOST - START })).items : [])
  };
};
export const albumTracks = (id: string): SongList => ({ first: () => v1.musicAlbum(id).then((a) => a.tracks) });
export const artistTracks = (id: string, shuffle = false) => tracksOf({ artistId: id, sort: shuffle ? 'random' : undefined });
export const likedTracks = (shuffle = false) => tracksOf({ favorite: true, sort: shuffle ? 'random' : undefined });
export const anyTracks = () => tracksOf({ sort: 'random' });
export const playlistTracks = (id: string): SongList => {
  let after: string | undefined;
  return {
    first: () => v1.musicPlaylist(id, { limit: START }).then((p) => ((after = p.nextAfter ?? undefined), p.tracks)),
    rest: async () => (after ? (await v1.musicPlaylist(id, { after })).tracks : [])
  };
};
