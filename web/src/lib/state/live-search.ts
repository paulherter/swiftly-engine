import { errorText } from '../api/error-text';
import { ApiError } from '../api/client';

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

  function fire(text: string) {
    timer = undefined;
    asked = text;
    o.onPause?.(text);
    o.onView({ kind: 'loading', previous: kept });
    const mine = (ctl = new AbortController());
    inflight = true;
    const part = (data: T) => {
      if (mine.signal.aborted || !inflight || o.isEmpty(data)) return;
      kept = data;
      o.onView({ kind: 'results', data });
    };
    o.run(text, mine.signal, part).then(
      (data) => {
        if (mine.signal.aborted) return;
        inflight = false;
        if (o.isEmpty(data)) {
          kept = null;
          o.onView({ kind: 'empty' });
        } else {
          kept = data;
          o.onView({ kind: 'results', data });
        }
      },
      (e: unknown) => {
        if (mine.signal.aborted) return;
        inflight = false;
        asked = '';
        if (e instanceof ApiError && e.kind === 'offline') o.onView({ kind: 'offline' });
        else o.onView({ kind: 'error', message: errorText(e) });
      }
    );
  }

  return {
    input(raw: string) {
      const text = raw.trim();
      if (text === pending) return;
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
