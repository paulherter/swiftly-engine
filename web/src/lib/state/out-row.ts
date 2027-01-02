import type { OutRow } from '../api/music';

// A row from outside: the last answer of this visit stands at once, a new one is asked for behind it. While the first one is on its way
// the server says when to ask again. A row that fails stays away and is never an error on the page.
const kept = new Map<string, OutRow<unknown>>();
/** An empty answer is asked for again so often, one that names a part until it is whole. */
const TRIES = 4;
const PARTS = 12;
/** Fetched because a pointer rests on the link: the page that opens takes it. */
const early = new Map<string, { at: number; row: Promise<OutRow<unknown>> }>();
const EARLY_MS = 10_000;

export const keptRow = <T>(key: string): OutRow<T> | undefined => kept.get(key) as OutRow<T> | undefined;
export const forgetRows = (): void => (kept.clear(), early.clear());
export function rowAhead<T>(key: string, ask: () => Promise<OutRow<T>>): void {
  if (kept.has(key) || Date.now() - (early.get(key)?.at ?? -EARLY_MS) < EARLY_MS) return;
  const row = ask();
  row.catch(() => early.delete(key));
  early.set(key, { at: Date.now(), row });
}
const taken = <T>(key: string): Promise<OutRow<T>> | undefined => {
  const e = early.get(key);
  early.delete(key);
  return e && Date.now() - e.at < EARLY_MS ? (e.row as Promise<OutRow<T>>) : undefined;
};

/** `tries`: of an empty answer, also of one that says nobody is there. `whole` waits for the rest of an answer that named a part only. `got` hears every answer; `done` says that nothing more will come. Gives back what ends it. */
export function askRow<T>(key: string, ask: () => Promise<OutRow<T>>, got: (r: OutRow<T>, done: boolean) => void, whole = ask, most = TRIES): () => void {
  let over = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let tries = 0;
  const old = keptRow<T>(key);
  if (old) got(old, !old.partial);
  const once = async (get = ask) => {
    const r = await (taken<T>(key) ?? get()).catch((): OutRow<T> => ({ available: true, away: true, items: [] }));
    // What stood there whole is not exchanged for a part of it.
    const less = !r.items.length || (!!r.partial && !!old && !old.partial);
    if (!less) kept.set(key, r);
    if (over) return;
    const wait = r.retryAfterSecs ?? (r.away && most > TRIES ? 5 : undefined);
    const again = wait !== undefined && (!!r.partial || !r.items.length) && ++tries < (r.partial ? PARTS : most);
    if (!less || !old) got(r, !again);
    if (again && r.partial && whole !== ask && tries === 1) void once(whole);
    else if (again) timer = setTimeout(once, Math.min(Math.max(wait, 2, 1.4 ** tries), 60) * 1000);
  };
  void once();
  return () => {
    over = true;
    clearTimeout(timer);
  };
}
