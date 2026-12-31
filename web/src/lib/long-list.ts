// A playlist of the music half that is fetched in parts: what of it is shown, and how all of it is played.
import { v1 } from './api/client';
import type { MusicPlaylist, TrackRow } from './api/music';

/** So many songs come at once. */
export const PART = 500;

/** The first part, or as much again as was shown: a page that is read anew does not get shorter under somebody. */
export const firstPart = (id: string, was?: MusicPlaylist): Promise<MusicPlaylist> => v1.musicPlaylist(id, { limit: Math.max(PART, was?.tracks.length ?? 0) });

/** `d` with the next part behind it. What came in by another way in the meantime is not shown twice. */
export function joined(d: MusicPlaylist, next: MusicPlaylist): MusicPlaylist {
  const have = new Set(d.entryIds);
  const add = next.entryIds.flatMap((e, i) => (have.has(e) ? [] : [i]));
  return { playlist: next.playlist, tracks: [...d.tracks, ...add.map((i) => next.tracks[i])], entryIds: [...d.entryIds, ...add.map((i) => next.entryIds[i])], ...(next.nextAfter ? { nextAfter: next.nextAfter } : {}) };
}

/** The songs behind what is shown. `undefined`: there are none. */
export const restOf = (id: string, d: MusicPlaylist): (() => Promise<TrackRow[]>) | undefined => {
  const after = d.nextAfter;
  return after ? () => v1.musicPlaylist(id, { after }).then((r) => r.tracks) : undefined;
};
export const allOf = async (id: string, d: MusicPlaylist): Promise<TrackRow[]> => [...d.tracks, ...((await restOf(id, d)?.()) ?? [])];

/** `d` in another order or with one less: the card counts what is not shown, too, and the next part goes on behind the last one shown. */
export function changed(d: MusicPlaylist, next: Pick<MusicPlaylist, 'tracks' | 'entryIds'>): MusicPlaylist {
  const long = (l: TrackRow[]) => l.reduce((n, x) => n + (x.durationMs ?? 0), 0);
  const last = next.entryIds.at(-1);
  return {
    ...next,
    playlist: { ...d.playlist, trackCount: d.playlist.trackCount + next.tracks.length - d.tracks.length, durationMs: d.playlist.durationMs + long(next.tracks) - long(d.tracks) },
    ...(d.nextAfter && last ? { nextAfter: last } : {})
  };
}
