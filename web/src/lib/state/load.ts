import { errorText } from '../api/error-text';
import { ApiError, numberOf, type ErrorNumber } from '../api/core';
import { reload } from './reload';

/** One state of a screen, never loose flags. */
export type Load<T> =
  | { kind: 'loading' }
  | { kind: 'empty' }
  | { kind: 'error'; message: string; /** The thing is gone for good (404): no retry. */ missing?: boolean; /** Somebody is busy or away: the same question may work in a moment. */ passing?: boolean; /** `E512`, to look up */ number?: ErrorNumber }
  | { kind: 'offline' }
  | { kind: 'ready'; data: T };

export const loading = { kind: 'loading' } as const;
/** The server knows no such thing for this person (any more): deleted, or no longer theirs to see. */
const lost = (s: Load<unknown>): boolean => s.kind === 'error' && s.missing === true;

// The last answer of a page, by key; that there is nothing is an answer, too. A page that is opened again (tab switch, Back) starts from it
// instead of from an empty skeleton, and refreshes behind it, so no frame is ever a bare page.
const memo: Map<string, Load<unknown>> = new Map(reload.keeps('pages', 12, () => [...memo]) as [string, Load<unknown>][]);
export const recall = <T>(key: string): Load<T> | undefined => memo.get(key) as Load<T> | undefined;
export function remember<T>(key: string, state: Load<T>): void {
  if (state.kind === 'ready' || state.kind === 'empty') (memo.delete(key), memo.set(key, state)); // the newest last
  else if (lost(state)) memo.delete(key);
}
/** The title is gone: its page must not come back from here. */
export const forget = (key: string): void => void memo.delete(key);
/** After a refresh: a failed refresh never replaces what the user already sees. That the thing is gone is no failure. */
export const keepShown = <T>(shown: Load<T>, next: Load<T>): Load<T> => (shown.kind === 'ready' && next.kind !== 'ready' && next.kind !== 'empty' && !lost(next) ? shown : next);

/** Runs a call and turns its result into a state. `isEmpty` decides what counts as empty. */
export async function settle<T>(run: () => Promise<T>, isEmpty: (d: T) => boolean = () => false): Promise<Load<T>> {
  try {
    const data = await run();
    return isEmpty(data) ? { kind: 'empty' } : { kind: 'ready', data };
  } catch (e) {
    if (e instanceof ApiError && e.kind === 'offline') return { kind: 'offline' };
    if (e instanceof ApiError && e.code === 'not_found') return { kind: 'error', message: errorText(e), missing: true, number: numberOf(e) };
    const passing = e instanceof ApiError && (e.status === 429 || e.status >= 500);
    return { kind: 'error', message: errorText(e), number: numberOf(e), ...(passing && { passing }) };
  }
}
