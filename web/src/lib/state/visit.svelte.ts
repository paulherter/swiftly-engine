// Going from one page to the next without a gap: the router fetches what the next page shows before it opens it, so the old page
// stands until the new one is whole. Without this a page opened as an empty shape every time.
import { untrack } from 'svelte';
import { loading, settle, type Load } from './load';
import { reload } from './reload';

/** What a page with an address of its own shows. `picture`: the large one, so it is there with the page. */
export type Source<T> = { name: string; /** `was`: what is known of it already */ get: (id: string, was?: T) => Promise<T>; picture?: (d: T) => string | undefined };

type Kept = { state: Load<unknown>; at: number };
/** An answer this young is not asked for again: the pointer that rests on a link has just fetched it. */
const FRESH_MS = 10_000;
/** What went wrong is only handed over to the page that opens, never kept: the next press asks again. */
const FAILED_MS = 1000;
/** Longer than this the old page does not stand there as if nothing had been pressed: the new one opens and waits by itself. */
const LONG_MS = 1000;
/** As many pages as somebody goes back and forth between; the oldest goes first. */
const MOST = 40;
/** The page does not wait longer for its picture; it then comes in as pictures do. */
const PICTURE_MS = 250;
// After a reload they stand there at once, and all of them are old enough to be asked for again.
const kept: Map<string, Kept> = new Map(
  reload.keeps('visits', 4, () => [...kept].filter(([, k]) => k.state.kind === 'ready').map(([key, k]) => [key, { ...k, at: 0 }])) as [string, Kept][]
);
const asking = new Map<string, Promise<Load<unknown>>>();

function keep(key: string, state: Load<unknown>): void {
  kept.delete(key);
  kept.set(key, { state, at: Date.now() });
  if (kept.size > MOST) kept.delete(kept.keys().next().value as string);
}
const fresh = (k: Kept | undefined): boolean => !!k && Date.now() - k.at < (k.state.kind === 'ready' ? FRESH_MS : FAILED_MS);

/** Two that ask for the same at once get the same answer. `anew`: something was changed, an answer from before does not count. */
function ask<T>(src: Source<T>, id: string, anew = false): Promise<Load<T>> {
  const key = `${src.name}:${id}`;
  const running = asking.get(key) as Promise<Load<T>> | undefined;
  if (running && !anew) return running;
  const old = kept.get(key)?.state as Load<T> | undefined;
  const p: Promise<Load<T>> = settle(() => src.get(id, old?.kind === 'ready' ? old.data : undefined)).then((s) => {
    if (asking.get(key) !== p) return asking.get(key) ? (asking.get(key) as Promise<Load<T>>) : ((kept.get(key)?.state ?? s) as Load<T>);
    asking.delete(key);
    keep(key, s);
    return s;
  });
  asking.set(key, p);
  return p;
}

let up = false;
/** The frame of the app stands. Before that no page waits for its answer, or the window would stay empty. */
export const appStands = (): void => void (up = true);

/** For `load` of a page: comes back once the page can be shown whole. A page seen before opens at once and asks behind it. */
export async function ahead<T>(src: Source<T>, id: string): Promise<void> {
  if (!up) return;
  const k = kept.get(`${src.name}:${id}`);
  if (k && (k.state.kind === 'ready' || fresh(k))) return;
  const s = await Promise.race([ask(src, id), new Promise<null>((done) => setTimeout(() => done(null), LONG_MS))]);
  const url = s?.kind === 'ready' && src.picture?.(s.data);
  if (!url || typeof Image === 'undefined') return;
  const img = new Image();
  img.src = url;
  await Promise.race([img.decode().catch(() => undefined), new Promise((done) => setTimeout(done, PICTURE_MS))]);
}

/** A page seen before that may have moved on since: a moment for the new answer, then it opens as it was. */
const SOON_MS = 300;
export async function renew<T>(src: Source<T>, id: string): Promise<void> {
  if (!up) return;
  drop(src, id);
  await Promise.race([ask(src, id), new Promise((done) => setTimeout(done, SOON_MS))]);
}
/** The page has moved on: what is kept of it must not come back. */
export const drop = <T>(src: Source<T>, id: string): void => void kept.delete(`${src.name}:${id}`);

/** The page changed what it shows: on the way back it still does. */
export const hold = <T>(src: Source<T>, id: string, data: T): void => keep(`${src.name}:${id}`, { kind: 'ready', data });

/** What was fetched ahead for a page that keeps its own state. */
export const taken = <T>(src: Source<T>, id: string): Load<T> | undefined => {
  const k = kept.get(`${src.name}:${id}`) as { state: Load<T>; at: number } | undefined;
  return k && (k.state.kind === 'ready' || fresh(k)) ? k.state : undefined;
};
/** The answer for such a page: the one just fetched ahead, or a new one. `anew`: only a new one counts. */
export const answer = <T>(src: Source<T>, id: string, anew = false): Promise<Load<T>> => {
  const k = kept.get(`${src.name}:${id}`) as { state: Load<T>; at: number } | undefined;
  return !anew && k && fresh(k) ? Promise.resolve(k.state) : ask(src, id, anew);
};

/** The state of such a page. It changes together with the address, never before and never after it. */
export class Visit<T> {
  view = $state.raw<Load<T>>(loading);
  /** Whose page is shown: what belongs to the page (heart, play, menu) asks this. */
  id = $state('');
  #src: Source<T>;

  constructor(src: Source<T>, id: () => string, opened?: (id: string) => void) {
    this.#src = src;
    $effect.pre(() => {
      const i = id();
      untrack(() => {
        this.#open(i);
        opened?.(i);
      });
    });
  }
  #open(i: string): void {
    const k = kept.get(`${this.#src.name}:${i}`) as { state: Load<T>; at: number } | undefined;
    this.id = i;
    this.view = k && (k.state.kind === 'ready' || fresh(k)) ? k.state : loading;
    if (!fresh(k)) void this.#ask(false);
  }
  /** Asks again. What is shown stays when the server does not answer; what is gone for good goes. */
  load = (): Promise<void> => this.#ask(true);
  async #ask(anew: boolean): Promise<void> {
    const i = this.id;
    const next = await ask(this.#src, i, anew);
    if (i !== this.id) return;
    const lost = next.kind === 'offline' || (next.kind === 'error' && !next.missing);
    if (!(this.view.kind === 'ready' && lost)) this.view = next;
  }
  /** The page changed its own thing: shown at once, and still so when somebody comes back. */
  put(data: T): void {
    this.view = { kind: 'ready', data };
    keep(`${this.#src.name}:${this.id}`, this.view);
  }
}
