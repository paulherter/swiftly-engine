import { SvelteMap } from 'svelte/reactivity';
import type { OutRow, OutSong, RequestRef } from '../api/music';

/** How the requests for songs stand, by the number of the song: the sheet of one changes it, and every list that shows the song says so
 *  at once. What was asked last counts: an answer of the server is newer than everything that happened before it was asked for. */
const known = new SvelteMap<string, { at: number; ref: RequestRef | null }>();
let clock = 0;

/** The moment a question goes out. */
export const asking = (): number => ++clock;
export const askedOf = (s: Pick<OutSong, 'mbid' | 'requested'>): RequestRef | null => (known.has(s.mbid) ? known.get(s.mbid)!.ref : (s.requested ?? null));
/** `at`: when it was asked for; without it, it happened just now. */
export function told(mbid: string, ref: RequestRef | null, at = asking()): void {
  if ((known.get(mbid)?.at ?? 0) <= at) known.set(mbid, { at, ref });
}
/** A list of songs, whose answer every other list hears, too. */
export async function hearing(ask: () => Promise<OutRow<OutSong>>): Promise<OutRow<OutSong>> {
  const at = asking();
  const r = await ask();
  for (const s of r.items) if (s.requested || known.has(s.mbid)) told(s.mbid, s.requested ?? null, at);
  return r;
}
