import { v1 } from '../api/client';
import { ApiError } from '../api/core';
import type { RequestRow } from '../api/types';
import { events } from './events';

/** How much a page needs to look by itself. `news`: a change may come and the socket tells it. `soon`: something is
 *  about to be there and nobody tells it. `off`: nothing is expected; what the socket says still shows. */
export type Needs = 'off' | 'news' | 'soon';

/** The engine reads the percent of a running download more often while somebody asks at least every 20 seconds. */
const SLOWEST = 10_000;
/** A look now and then while the socket is up: a message can be lost, a connection can die without a word. */
const SAFETY = 60_000;
/** After so many looks for something nobody promised (about five minutes) it is no longer urgent. */
const URGENT = 30;

/** Milliseconds until the next look, null for none. `tries`: looks since the last change. */
export function nextLook(tries: number, tells: boolean, needs: Needs): number | null {
  if (needs === 'off') return null;
  if (needs === 'news' ? tells : tries >= URGENT) return SAFETY;
  return Math.min(SLOWEST, 1000 * 2 ** Math.min(tries, 10));
}

/** The numbers of a connected Seerr: only the engine's own requests are told on the socket. */
export const isTold = (id: string): boolean => !/^\d{1,12}$/.test(id);

/** What one request on a page still waits for. Fulfilled is not the end: its title can reach the library a moment later. */
export function needsOf(r: Pick<RequestRow, 'state' | 'itemId'>): Needs {
  if (r.state === 'declined' || r.state === 'failed') return 'off';
  if (r.state === 'available') return r.itemId ? 'off' : 'soon';
  return r.state === 'partially_available' && !r.itemId ? 'soon' : 'news';
}
export const mostUrgent = (l: Needs[]): Needs => (l.includes('soon') ? 'soon' : l.includes('news') ? 'news' : 'off');

/** Two answers can overtake each other: the newer one counts. */
export const newer = <T extends { id: string; updatedAt?: number }>(was: T | null | undefined, now: T): T => (was && was.id === now.id && (was.updatedAt ?? 0) > (now.updatedAt ?? Infinity) ? was : now);

export interface Follow<T = RequestRow> {
  /** asks the engine and shows the answer */
  look: () => Promise<void>;
  needs: () => Needs;
  /** a request the engine told of */
  told: (r: T) => void;
  /** one was taken back or deleted */
  gone?: (id: string) => void;
  /** the message that tells of them: those of music have their own */
  type?: 'request' | 'music_request';
  /** whether the socket speaks of these requests at all */
  tells?: () => boolean;
}
type Link = Pick<typeof events, 'up' | 'hold' | 'on' | 'onLink'>;

/** Keeps requests on an open page as they are on the server: by the shared socket, and by looks of its own where the
 *  socket is not there. Nothing runs while the page is hidden. `changed` starts the looks over, `stop` ends it all. */
export function follow<T = RequestRow>(f: Follow<T>, link: Link = events): { changed: () => void; stop: () => void } {
  let tries = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let looking = false;
  let ended = false;
  const visible = () => document.visibilityState === 'visible';

  function plan() {
    clearTimeout(timer);
    if (ended || !visible()) return;
    const wait = nextLook(tries, link.up && (f.tells?.() ?? true), f.needs());
    if (wait !== null) timer = setTimeout(() => void look(), wait);
  }
  async function look() {
    if (looking || ended || !visible()) return;
    looking = true;
    clearTimeout(timer);
    tries++;
    // An answer that did not come is no news: the next look asks again.
    await f.look().catch(() => {});
    looking = false;
    plan();
  }
  const changed = () => {
    tries = 0;
    plan();
  };
  const seen = () => {
    tries = 0;
    if (visible() && f.needs() !== 'off') void look();
    else plan();
  };
  const off = [
    link.on(f.type ?? 'request', (m) => {
      f.told(m.request as T);
      changed();
    }),
    ...(f.gone ? [link.on('request_removed', (m) => f.gone?.(String(m.id)))] : []),
    // What happened while nobody listened is asked for once.
    link.onLink((up) => (up ? seen() : changed())),
    link.hold()
  ];
  document.addEventListener('visibilitychange', seen);
  plan();
  return {
    changed,
    stop() {
      ended = true;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', seen);
      off.forEach((end) => end());
    }
  };
}

/** So many looks a fulfilled request may wait for its title before the page says "da" without a way to it. */
const PATIENCE = 6;

/** Follows the one request of a page. Fulfilled and playable come together: until the library has the title the page keeps
 *  what it says. `find`: its page in the library, '' while there is none. `show` gets that page as soon as there is one.
 *  `gone`: it was taken back or deleted in another window; nothing follows after that. */
export function followRequest(o: { id: string; now: () => RequestRow | null; itemId: () => string; find: (r: RequestRow) => Promise<string>; show: (r: RequestRow, itemId: string) => void; gone: () => void }, link: Link = events): { stop: () => void } {
  /** fulfilled, but its title is not found yet */
  let held: RequestRow | null = null;
  let waited = 0;
  let turn = 0;
  let ended = false;

  async function take(got: RequestRow) {
    const row = newer(held ?? o.now(), got);
    const mine = ++turn;
    const here = row.state === 'available' || row.state === 'partially_available';
    if (!here || o.itemId()) {
      held = null;
      return o.show(row, o.itemId());
    }
    const itemId = await o.find(row);
    if (ended || mine !== turn) return;
    if (!itemId && ++waited < PATIENCE && o.now()?.state !== row.state) return void (held = row);
    held = null;
    o.show(row, itemId);
  }
  function stop() {
    ended = true;
    live.stop();
  }
  function gone() {
    if (ended) return;
    stop();
    o.gone();
  }
  const live = follow(
    {
      look: async () => {
        try {
          const r = await v1.oneRequest(o.id);
          if (!ended) await take(r);
        } catch (e) {
          // Nobody told of it: the server does not know it any more.
          if (e instanceof ApiError && e.code === 'not_found') gone();
        }
      },
      needs: () => {
        const r = o.now();
        return held ? 'soon' : r ? needsOf({ state: r.state, itemId: o.itemId() }) : 'off';
      },
      told: (r) => {
        if (r.id === o.id) void take(r).then(() => !ended && live.changed());
      },
      gone: (id) => id === o.id && gone(),
      tells: () => isTold(o.id)
    },
    link
  );
  return { stop };
}

export const onItsWay = (r: Pick<RequestRow, 'state'>): boolean => r.state === 'pending' || r.state === 'approved' || r.state === 'processing';

/** Puts one row where it belongs in a list of requests: what waits for a manager, and the rest, newest first.
 *  Somebody else's request only shows to a manager, or where it already stood. */
export function place<T extends { waiting: RequestRow[]; latest: RequestRow[] }>(d: T, got: RequestRow, who: { id?: string; manage: boolean }): T {
  const was = [...d.waiting, ...d.latest].find((r) => r.id === got.id);
  if (!was && !who.manage && got.userId !== who.id) return d;
  const row = newer(was, got);
  const swap = (l: RequestRow[]) => l.map((r) => (r.id === row.id ? row : r));
  if (was && (was.state === 'pending') === (row.state === 'pending')) return { ...d, waiting: swap(d.waiting), latest: swap(d.latest) };
  const others = (l: RequestRow[]) => l.filter((r) => r.id !== row.id);
  const into = who.manage && row.state === 'pending';
  return {
    ...d,
    waiting: into ? [...others(d.waiting), row] : others(d.waiting),
    latest: into ? others(d.latest) : [...others(d.latest), row].sort((a, b) => b.createdAt - a.createdAt)
  };
}
