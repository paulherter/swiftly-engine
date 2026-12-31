import { errorText } from '../api/error-text';
import { ApiError } from '../api/client';
import { recall, remember } from './load';

/** One state of the search page. `loading` keeps the last results (`previous`) so the page never blanks while typing on. */
export type SearchView<T> =
  | { kind: 'idle' }
  | { kind: 'loading'; previous: T | null }
  | { kind: 'results'; data: T }
  | { kind: 'empty' }
  | { kind: 'error'; message: string }
  | { kind: 'offline' };

export interface LiveSearchOptions<T> {
  /** `part` shows what is known already while the rest is still on its way; nothing in it = the wait goes on. */
  run: (text: string, signal: AbortSignal, part: (data: T) => void) => Promise<T>;
  isEmpty: (data: T) => boolean;
  onView: (view: SearchView<T>) => void;
  /** Called once typing has paused for `delay` (the address follows this, not every letter). */
  onPause?: (text: string) => void;
  delay?: number;
  /** Under this name the last answer is kept for the way back to the page. */
  keep?: string;
}

export const SEARCH_DELAY_MS = 200;

/**
 * Debounced lookup: every input restarts a timer, an answer that typing has overtaken is aborted and dropped,
 * and the last results stay on screen until the next ones arrive.
 */
export function createLiveSearch<T>(o: LiveSearchOptions<T>) {
  const delay = o.delay ?? SEARCH_DELAY_MS;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let ctl: AbortController | undefined;
  let kept: T | null = null; // last results shown
  let asked = ''; // text of the lookup in flight or last answered
  let pending = ''; // text waiting for the pause
  let inflight = false;

  const stop = () => {
    clearTimeout(timer);
    timer = undefined;
    if (ctl && !ctl.signal.aborted) {
      ctl.abort();
      if (inflight) asked = ''; // an unanswered lookup is gone, so typing back to its word asks again
    }
    ctl = undefined;
  };

  /** `behind`: the answer stands already and is only renewed: no parts of it, no waiting, and a failure leaves it there. */
  function fire(text: string, behind = false) {
    timer = undefined;
    asked = text;
    if (!behind) {
      o.onPause?.(text);
      o.onView({ kind: 'loading', previous: kept });
    }
    const mine = (ctl = new AbortController());
    inflight = true;
    const part = (data: T) => {
      if (behind || mine.signal.aborted || !inflight || o.isEmpty(data)) return;
      kept = data;
      o.onView({ kind: 'results', data });
    };
    o.run(text, mine.signal, part).then(
      (data) => {
        if (mine.signal.aborted) return;
        inflight = false;
        if (o.isEmpty(data)) {
          kept = null;
          if (o.keep) remember(o.keep, { kind: 'empty' });
          o.onView({ kind: 'empty' });
        } else {
          kept = data;
          if (o.keep) remember(o.keep, { kind: 'ready', data: { text, data } });
          o.onView({ kind: 'results', data });
        }
      },
      (e: unknown) => {
        if (mine.signal.aborted) return;
        inflight = false;
        asked = '';
        if (behind) return;
        if (e instanceof ApiError && e.kind === 'offline') o.onView({ kind: 'offline' });
        else o.onView({ kind: 'error', message: errorText(e) });
      }
    );
  }

  /** Back on the page with the word it was left with: its answer stands at once. */
  function resume(text: string): boolean {
    const was = o.keep ? recall<{ text: string; data: T }>(o.keep) : undefined;
    if (was?.kind !== 'ready' || was.data.text !== text) return false;
    pending = text;
    kept = was.data.data;
    o.onView({ kind: 'results', data: kept });
    fire(text, true);
    // The address names the word here, too, or Back and a reload find an empty search.
    timer = setTimeout(() => o.onPause?.(text), delay);
    return true;
  }
  let opened = false;

  return {
    input(raw: string) {
      const text = raw.trim();
      if (text === pending) return;
      const first = !opened;
      opened = true;
      if (first && resume(text)) return;
      pending = text;
      stop();
      if (!text) {
        kept = null;
        asked = '';
        o.onView({ kind: 'idle' });
        return;
      }
      if (text === asked) return; // typed on and back to the same word: the answer on screen is still right
      timer = setTimeout(() => fire(text), delay);
    },
    /** Runs the current word again at once (after an error). */
    retry() {
      if (!pending) return;
      stop();
      fire(pending);
    },
    dispose: stop
  };
}
