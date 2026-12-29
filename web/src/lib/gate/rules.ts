// The rules of the sign-in page: which page comes first, and what a refused sign-in says.
import { ApiError } from '../api/core';
import { errorText } from '../api/error-text';
import type { PublicUser } from '../api/auth';
import { t } from '../i18n';

export type Page = 'who' | 'pin' | 'password' | 'name' | 'quick';

/** The list is empty from outside the home network: then name and password come at once. */
export const firstPage = (people: PublicUser[]): Page => (people.length ? 'who' : 'name');

/** What a press on a face leads to; `open`: no password and no PIN, the person is in right away. */
export const pageOf = (p: PublicUser): 'pin' | 'password' | 'open' => (p.hasPin ? 'pin' : p.hasPassword ? 'password' : 'open');

export const PIN_MIN = 4;
export const PIN_MAX = 6;
export const pinOnly = (raw: string) => raw.replace(/\D/g, '').slice(0, PIN_MAX);

/** `wait`: seconds until the server takes the next try (a locked PIN: up to 15 minutes), 0 when it takes one now. */
export type Refused = { text: string; wait: number };
const SHORT_WAIT = 15;

export function refused(e: unknown, way: 'pin' | 'password' | 'name' | 'open'): Refused {
  const f = e instanceof ApiError ? e : null;
  if (f?.code === 'rate_limited') return { text: '', wait: f.retryAfter || SHORT_WAIT };
  if (f?.code === 'overloaded') return { text: t('Der Server ist gerade ausgelastet. Gleich geht es wieder.'), wait: 0 };
  if (f?.status === 401) {
    return { text: way === 'pin' ? t('Die PIN passt nicht.') : way === 'password' ? t('Das Passwort passt nicht. Groß- und Kleinschreibung zählt.') : t('Name oder Passwort stimmt nicht.'), wait: 0 };
  }
  if (!f || f.kind === 'offline') return { text: t('Keine Verbindung. Versuch es gleich noch mal.'), wait: 0 };
  return { text: errorText(f), wait: 0 };
}

/** 899 -> "14:59". */
export const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
