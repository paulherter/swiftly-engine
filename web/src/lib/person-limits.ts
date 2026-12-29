// Per person: devices signed in at once and the lock after wrong passwords (server: PATCH /admin/users/{id}).
export const LOCK_DEFAULT = 3;
export const NO_LOCK = -1;

/** A whole number from `min` to `max`, else `undefined` (text from a field). */
export function wholeIn(s: string, min: number, max: number): number | undefined {
  const v = s.trim();
  if (!/^\d+$/.test(v)) return undefined;
  const n = Number(v);
  return n >= min && n <= max ? n : undefined;
}

/** Lock after this many wrong passwords; the server's -1 (and anything below 1) means never. */
export const lockAfter = (n: number): number | null => (n >= 1 ? n : null);

export const sessionsText = (n: number): string => (n >= 1 ? String(n) : '');

/** The field of the session limit: empty = no limit (0). `undefined` = not a number. */
export function sessionsFromText(s: string): number | undefined {
  return s.trim() === '' ? 0 : wholeIn(s, 1, 99);
}
