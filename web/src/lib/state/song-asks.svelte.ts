import { SvelteMap } from 'svelte/reactivity';
import { v1 } from '../api/client';
import type { MusicRequest, OutRow, OutSong, RequestRef, SongFrom } from '../api/music';
import { askProblem } from '../music-asked';
import { toast } from '../parts/toast';

/** `songFrom`: the release that brings the song, and how many others come with it. */
export type SongRef = RequestRef & { songFrom?: SongFrom };

/** How the requests for songs stand, by the number of the song: the sheet of one changes it, and every list that shows the song says so
 *  at once. What was asked last counts: an answer of the server is newer than everything that happened before it was asked for. */
const known = new SvelteMap<string, { at: number; ref: SongRef | null }>();
let clock = 0;

/** The moment a question goes out. */
export const asking = (): number => ++clock;
export const askedOf = (s: Pick<OutSong, 'mbid' | 'requested'>): SongRef | null => (known.has(s.mbid) ? known.get(s.mbid)!.ref : (s.requested ?? null));
/** `at`: when it was asked for; without it, it happened just now. */
export function told(mbid: string, ref: SongRef | null, at = asking()): void {
  const was = known.get(mbid);
  if ((was?.at ?? 0) > at) return;
  const from = ref && !ref.songFrom && was?.ref?.id === ref.id ? was?.ref?.songFrom : undefined;
  known.set(mbid, { at, ref: from ? { ...ref!, songFrom: from } : ref });
}

const sending = new Set<string>();
/** One press asks for a song. It says so at once; when the server does not take it, it stands as before and says why. */
export async function askSong(s: OutSong, straight: boolean): Promise<MusicRequest | null> {
  if (sending.has(s.mbid)) return null;
  const was = askedOf(s);
  const ask = s.ask ?? { kind: 'track' as const, mbid: s.mbid, title: s.title, artist: s.artists[0]?.name };
  sending.add(s.mbid);
  told(s.mbid, { state: straight ? 'approved' : 'pending' });
  try {
    const r = await v1.musicRequest(ask.kind, ask.mbid, ask.title, ask.artist, ...(ask.kind === 'track' && s.coverUrl ? [s.coverUrl] : []));
    told(s.mbid, r);
    return r;
  } catch (e) {
    told(s.mbid, was);
    void toast(askProblem(e), 'warn');
    return null;
  } finally {
    sending.delete(s.mbid);
  }
}
/** A list of songs, whose answer every other list hears, too. */
export async function hearing(ask: () => Promise<OutRow<OutSong>>): Promise<OutRow<OutSong>> {
  const at = asking();
  const r = await ask();
  for (const s of r.items) if (s.requested || known.has(s.mbid)) told(s.mbid, s.requested ?? null, at);
  return r;
}
