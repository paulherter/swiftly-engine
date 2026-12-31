// What stood on the pages when somebody loads this tab anew: it stands there again at once and is asked for behind, as on every way back.
// Kept in the tab's own store from the moment the page closes until it is there again, for the person it belongs to and nobody else;
// signing out clears it (leave.ts: everything of ours in that store goes).
import type { UserData } from '../api/types';

type Entry = [string, unknown];
type Store = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
type Kept = { who: string; at: number; of: Record<string, Entry[]> };
const KEY = 'swiftly-reload';
/** A page is back within seconds. What is older was not loaded anew, it was found again. */
const AGE_MS = 60_000;
/** Characters of one kind: a wall of thousands of titles is not worth the wait of writing it down. */
const MOST = 1_200_000;

const store = (which: 'localStorage' | 'sessionStorage'): Store | null => {
  try {
    return globalThis[which] ?? null;
  } catch {
    return null;
  }
};
/** Who is signed in in this browser, whatever this page thinks, and in which language: the pages carry texts of the server. */
function person(local = store('localStorage')): string {
  try {
    const id = (JSON.parse(local?.getItem('swiftly.user') ?? 'null') as { id?: string } | null)?.id;
    return id ? `${id} ${local?.getItem('swiftly.lang') ?? ''}` : '';
  } catch {
    return '';
  }
}

export class Reload {
  /** What was changed on a title since its page was read. */
  now: (id: string) => UserData | undefined = () => undefined;
  #kinds = new Map<string, { most: number; all: () => Entry[] }>();
  #back: Record<string, Entry[]> = {};
  /** Whose pages these are; empty while nobody is signed in. */
  #who: string;

  constructor(
    private who: () => string,
    private tab: Store | null,
    anew: boolean
  ) {
    this.#who = who();
    try {
      const k = JSON.parse(tab?.getItem(KEY) ?? 'null') as Kept | null;
      tab?.removeItem(KEY);
      if (anew && k && k.who && k.who === this.#who && Date.now() - k.at < AGE_MS) this.#back = k.of;
    } catch {
      /* nothing is known */
    }
  }
  /** Somebody signed in on a page that belonged to nobody: from here on it is theirs. */
  signedIn(): void {
    this.#who ||= this.who();
  }
  /** What there was of this kind, the oldest first; `all` says what there is when the page closes, the newest `most` of it are kept. */
  keeps(kind: string, most: number, all: () => Entry[]): Entry[] {
    this.#kinds.set(kind, { most, all });
    return this.#back[kind] ?? [];
  }
  /** The page closes. */
  save(): void {
    const who = this.who();
    // Somebody else has signed in, or nobody is: what is here is not theirs.
    if (!who || (this.#who && this.#who !== who)) return;
    const of: string[] = [];
    for (const [kind, { most, all }] of this.#kinds) {
      const list: string[] = [];
      let room = MOST;
      for (const e of all().slice(-most).reverse()) {
        const s = JSON.stringify(e, this.#fresh);
        if ((room -= s.length) < 0) break;
        list.unshift(s);
      }
      of.push(`${JSON.stringify(kind)}:[${list.join()}]`);
    }
    try {
      this.tab?.setItem(KEY, `{"who":${JSON.stringify(who)},"at":${Date.now()},"of":{${of.join()}}}`);
    } catch {
      /* no room or no store: the pages come up as on the first visit */
    }
  }
  // A heart or a tick given since: the title is kept with it, or it would go out and come back.
  #fresh = (_: string, v: unknown): unknown => {
    if (!v || typeof v !== 'object' || !('id' in v) || !('kind' in v)) return v;
    const now = this.now(String(v.id));
    return now ? { ...v, userData: now } : v;
  };
}

const anew = () => {
  try {
    return (performance.getEntriesByType('navigation')[0] as PerformanceNavigationTiming | undefined)?.type === 'reload';
  } catch {
    return false;
  }
};
export const reload = new Reload(person, store('sessionStorage'), anew());
if (typeof window !== 'undefined') addEventListener('pagehide', () => reload.save());
