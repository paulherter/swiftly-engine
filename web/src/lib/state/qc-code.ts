// The open Quick Connect code of the login page and the rules for polling it. Pure decisions, so they are testable.
import type { QcStart } from '#lib/api/auth';

export const QC_KEY = 'swiftly.qc';
/** The engine drops a code after 5 minutes (SECURITY.md 2.3). */
export const QC_TTL_MS = 5 * 60_000;

type Store = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
const store = (s?: Store): Store | null => {
  try {
    return s ?? sessionStorage;
  } catch {
    return null;
  }
};

/** A kept code that is still worth showing: young enough, well formed. No network question: a gone code is found by the poll. */
export function resumable(raw: string | null, now: number): QcStart | null {
  try {
    const s = JSON.parse(raw ?? 'null') as Partial<QcStart> | null;
    if (!s || typeof s.code !== 'string' || typeof s.secret !== 'string' || typeof s.startedAt !== 'number') return null;
    return now - s.startedAt > QC_TTL_MS - 15_000 ? null : (s as QcStart);
  } catch {
    return null;
  }
}

export function keepQc(s: QcStart, storage?: Store): void {
  try {
    store(storage)?.setItem(QC_KEY, JSON.stringify(s));
  } catch {
    /* no storage: every visit asks for a new code */
  }
}
export function readQc(now: number, storage?: Store): QcStart | null {
  try {
    return resumable(store(storage)?.getItem(QC_KEY) ?? null, now);
  } catch {
    return null;
  }
}
/** Forget the code: it is used up, expired, or its sign-in ended. Call on every sign-in and sign-out. */
export function forgetQc(storage?: Store): void {
  try {
    store(storage)?.removeItem(QC_KEY);
  } catch {
    /* nothing kept */
  }
}

export type PollStep = 'stop' | 'expire' | 'skip' | 'ask';
/** What one poll round does. Only 'ask' sends GET /QuickConnect/Connect: never for a code that was left, expired or whose page is hidden. */
export function pollStep(p: { current: boolean; now: number; endsAt: number; tabHidden: boolean }): PollStep {
  if (!p.current) return 'stop';
  if (p.now >= p.endsAt) return 'expire';
  if (p.tabHidden) return 'skip';
  return 'ask';
}
