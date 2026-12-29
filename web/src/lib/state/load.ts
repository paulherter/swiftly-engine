import { errorText } from '../api/error-text';
import { ApiError } from '../api/client';

/** One state of a screen, never loose flags. */
export type Load<T> =
  | { kind: 'loading' }
  | { kind: 'empty' }
  | { kind: 'error'; message: string; /** The thing is gone for good (404): no retry. */ missing?: boolean }
  | { kind: 'offline' }
  | { kind: 'ready'; data: T };

export const loading = { kind: 'loading' } as const;

// The last ready state of a page, by key. A page that is opened again (tab switch, Back) starts from it
// instead of from an empty skeleton, and refreshes behind it, so no frame is ever a bare page.
const memo = new Map<string, Load<unknown>>();
export const recall = <T>(key: string): Load<T> | undefined => memo.get(key) as Load<T> | undefined;
export function remember<T>(key: string, state: Load<T>): void {
  if (state.kind === 'ready') memo.set(key, state);
}
/** The title is gone: its page must not come back from here. */
export const forget = (key: string): void => void memo.delete(key);
/** After a refresh: a failed refresh never replaces what the user already sees. */
export const keepShown = <T>(shown: Load<T>, next: Load<T>): Load<T> => (shown.kind === 'ready' && next.kind !== 'ready' && next.kind !== 'empty' ? shown : next);

/** Runs a call and turns its result into a state. `isEmpty` decides what counts as empty. */
export async function settle<T>(run: () => Promise<T>, isEmpty: (d: T) => boolean = () => false): Promise<Load<T>> {
  try {
    const data = await run();
    return isEmpty(data) ? { kind: 'empty' } : { kind: 'ready', data };
  } catch (e) {
    if (e instanceof ApiError && e.kind === 'offline') return { kind: 'offline' };
    if (e instanceof ApiError && e.code === 'not_found') return { kind: 'error', message: errorText(e), missing: true };
    return { kind: 'error', message: errorText(e) };
  }
}
