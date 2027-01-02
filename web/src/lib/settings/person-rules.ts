// What stands on the rows of one person, and the lists their values come from.
import type { Person, Schedule } from '../api/admin';
import { t } from '../i18n';
import { NO_LOCK, lockAfter } from '../person-limits';

export type Choices<V> = [V, string][];
/** The offered values; the saved one joins them when it is another (an import, an older setup). */
const withSaved = (offered: number[], saved: number) => (offered.includes(saved) ? offered : [...offered, saved]);

export const deviceLimits = (saved: number): Choices<number> => withSaved([0, 1, 2, 3, 4, 6], Math.max(0, saved)).map((n) => [n, n === 0 ? t('Kein Limit') : n === 1 ? t('1 Gerät') : t('{n} Geräte', { n })]);
/** Away from home as one row: not allowed, or up to this many bits per second (0 = the original). */
export const NOT_AWAY = -1;
type Away = Pick<Person, 'enableRemoteAccess' | 'remoteBitrateLimit'>;
export const awayOf = (p: Away): number => (p.enableRemoteAccess ? p.remoteBitrateLimit : NOT_AWAY);
export const awayChoices = (p: Away): Choices<number> => [[NOT_AWAY, t('Nicht erlaubt')], ...withSaved([0, 20, 12, 8, 4, 2].map((n) => n * 1_000_000), p.remoteBitrateLimit).map((n): [number, string] => [n, n === 0 ? t('Original') : t('{n} Mbit/s', { n: Math.round(n / 100_000) / 10 })])];
/** What is sent: only what changes. The quality stays saved while it is not allowed. */
export const awayPatch = (p: Away, to: number): Partial<Away> => (to === NOT_AWAY ? { enableRemoteAccess: false } : { ...(!p.enableRemoteAccess && { enableRemoteAccess: true }), ...(to !== p.remoteBitrateLimit && { remoteBitrateLimit: to }) });
export const TOGETHER = (): Choices<NonNullable<Person['syncPlayAccess']>> => [['CreateAndJoinGroups', t('Erstellen und beitreten')], ['JoinGroups', t('Nur beitreten')], ['None', t('Aus')]];
export const lockChoices = (saved: number): Choices<number> => withSaved([NO_LOCK, 3, 5, 10], lockAfter(saved) ?? NO_LOCK).map((n) => [n, n === NO_LOCK ? t('Aus') : t('Nach {n}', { n })]);

const AGES = ['0', '6', '12', '16', '18'];
export const ageName = (a: string): string => (AGES.includes(a) ? t('Ab {age}', { age: a }) : a);
/** A limit that came from an import (`PG-13`) stays in the list instead of silently showing "Keine". */
export const ageChoices = (saved: string | null | undefined): Choices<string> => [['', t('Keine')], ...(saved && !AGES.includes(saved) ? [...AGES, saved] : AGES).map((a): [string, string] => [a, ageName(a)])];

export const DAYS = (): Choices<string> => [
  ['Everyday', t('Jeden Tag')],
  ['Weekday', t('Montag bis Freitag')],
  ['Weekend', t('Wochenende')],
  ['Monday', t('Montag')],
  ['Tuesday', t('Dienstag')],
  ['Wednesday', t('Mittwoch')],
  ['Thursday', t('Donnerstag')],
  ['Friday', t('Freitag')],
  ['Saturday', t('Samstag')],
  ['Sunday', t('Sonntag')]
];
const two = (n: number) => String(n).padStart(2, '0');
/** Minutes since midnight as `08:00`; the end of the day is `24:00`. */
export const clockText = (min: number): string => `${two(Math.floor(min / 60))}:${two(min % 60)}`;
/** `16:00` as minutes since midnight, `undefined` when it is no time of day. */
export function clockMinutes(s: string): number | undefined {
  const m = /^(\d{1,2}):([0-5]\d)$/.exec(s.trim());
  const min = m ? Number(m[1]) * 60 + Number(m[2]) : NaN;
  return min <= 1440 ? min : undefined;
}
export const timeLine = (w: Pick<Schedule, 'startMinute' | 'endMinute'>): string => t('{from} bis {to}', { from: clockText(w.startMinute), to: clockText(w.endMinute) });

export const isLocked = (p: Pick<Person, 'isDisabled' | 'lockedUntil'>, now = Date.now()): boolean => p.isDisabled || (p.lockedUntil ?? 0) > now;
/** Waits for the first password and gets in with a link only: invited, or moved over without one (administrators and people who were here before too). */
export const isInvited = (p: Pick<Person, 'isAdmin' | 'lastLoginAt' | 'passwordMissing'>): boolean => p.passwordMissing ?? (!p.isAdmin && !p.lastLoginAt);

/** The row "Jugendschutz": the age, else whether anything is set at all. `groups` = the ones the page shows. */
export function youthValue(p: Pick<Person, 'parentalRating' | 'blockUnratedItems' | 'blockedTags' | 'allowedTags' | 'accessSchedules'>, groups: string[]): string {
  if (p.parentalRating) return ageName(p.parentalRating);
  return p.blockedTags.length || p.allowedTags.length || p.accessSchedules.length || (p.blockUnratedItems ?? []).some((g) => groups.includes(g)) ? t('Ein') : t('Aus');
}

/** The libraries after one was switched; `null` = all of them. `all` holds the hidden ones too: they must not close quietly. */
export function librariesAfter(seen: string[] | null, all: string[], id: string, on: boolean): string[] | null {
  const now = new Set(seen ?? all);
  if (on) now.add(id);
  else now.delete(id);
  return all.every((x) => now.has(x)) ? null : [...now];
}
export function librariesValue(seen: string[] | null, shown: string[]): string {
  const n = seen === null ? shown.length : shown.filter((id) => seen.includes(id)).length;
  return n === shown.length ? t('Alle') : t('{n} von {total}', { n, total: shown.length });
}
