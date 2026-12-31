import type { OutRow } from '../api/music';

// A row from outside: the last answer of this visit stands at once, a new one is asked for behind it. While the first one is on its way
// the server says when to ask again. A row that fails stays away and is never an error on the page.
const kept = new Map<string, OutRow<unknown>>();
const TRIES = 4;

export const keptRow = <T>(key: string): OutRow<T> | undefined => kept.get(key) as OutRow<T> | undefined;
export const forgetRows = (): void => kept.clear();

/** `got` hears every answer; `done` says that nothing more will come. Gives back what ends it. */
export function askRow<T>(key: string, ask: () => Promise<OutRow<T>>, got: (r: OutRow<T>, done: boolean) => void): () => void {
  let over = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let tries = 0;
  const old = keptRow<T>(key);
  if (old) got(old, true);
  const once = async () => {
    const r = await ask().catch((): OutRow<T> => ({ available: true, away: true, items: [] }));
    if (r.items.length) kept.set(key, r);
    if (over) return;
    const again = r.retryAfterSecs !== undefined && !r.items.length && ++tries < TRIES;
    if (r.items.length || !old) got(r, !again);
    if (again) timer = setTimeout(once, Math.min(Math.max(r.retryAfterSecs!, 2), 60) * 1000);
  };
  void once();
  return () => {
    over = true;
    clearTimeout(timer);
  };
}
