import type { OutRow, OutSong } from '../api/music';

/** Songs from outside for one word. `coming`: nothing yet, and nobody said that there is nothing. `down`: nobody answers; it is asked again. */
export type Far = { songs: OutSong[]; is: 'coming' | 'there' | 'down' };

const TRIES = 7;
const pause = (ms: number, signal: AbortSignal) => new Promise<void>((done) => {
  const t = setTimeout(done, ms);
  signal.addEventListener('abort', () => (clearTimeout(t), done()), { once: true });
});

/** Shows the first songs, then all of them. A source that is busy is asked again by itself and never taken for "there is nothing". */
export async function askFar(ask: (parts: boolean) => Promise<OutRow<OutSong>>, signal: AbortSignal, got: (f: Far) => void): Promise<void> {
  let songs: OutSong[] = [];
  let parts = true;
  for (let n = 0; n < TRIES; n++) {
    const r = await ask(parts).catch(() => null);
    if (signal.aborted) return;
    if (r?.items.length) songs = r.items;
    const over = !!r && !r.partial && !r.away && (!!r.items.length || !r.retryAfterSecs);
    if (over || songs.length) got({ songs, is: 'there' });
    else got({ songs, is: n ? 'down' : 'coming' });
    if (over) return;
    // A part was there: the next question waits for the whole answer.
    if (r?.partial && parts) parts = false;
    else await pause(Math.min(Math.max(r?.retryAfterSecs ?? 3, 2, 1.6 ** n), 30) * 1000, signal);
    if (signal.aborted) return;
  }
  got({ songs, is: songs.length ? 'there' : 'down' });
}
