// Rules of the own settings page: the choices, what a password change needs, how the server's answers read in German.
import { ApiError } from './api/core';
import type { SubtitleMode, UiLanguage } from './api/me';
import { t } from './i18n';

export const SUBTITLE_MODES: { id: SubtitleMode; label: string }[] = [
  { id: 'Default', label: 'Wie in der Datei' },
  { id: 'Always', label: 'Immer' },
  { id: 'OnlyForced', label: 'Nur erzwungene' },
  { id: 'Smart', label: 'Nur bei fremder Sprache' },
  { id: 'None', label: 'Aus' }
];

export const UI_LANGUAGES: { id: UiLanguage; label: string }[] = [
  { id: 'auto', label: 'Wie der Browser' },
  { id: 'de', label: 'Deutsch' },
  { id: 'en', label: 'English' }
];

/** Three-letter codes, the form Jellyfin keeps in `AudioLanguagePreference`; '' = no preference. */
export const MEDIA_LANGUAGES: { id: string; label: string }[] = [
  { id: '', label: 'Keine Vorgabe' },
  { id: 'deu', label: 'Deutsch' },
  { id: 'eng', label: 'Englisch' },
  { id: 'fra', label: 'Französisch' },
  { id: 'spa', label: 'Spanisch' },
  { id: 'ita', label: 'Italienisch' },
  { id: 'por', label: 'Portugiesisch' },
  { id: 'nld', label: 'Niederländisch' },
  { id: 'pol', label: 'Polnisch' },
  { id: 'tur', label: 'Türkisch' },
  { id: 'rus', label: 'Russisch' },
  { id: 'jpn', label: 'Japanisch' },
  { id: 'kor', label: 'Koreanisch' },
  { id: 'zho', label: 'Chinesisch' }
];

/** Older clients wrote "ger" or "de": show them as the matching choice. */
const ALIASES: Record<string, string> = { ger: 'deu', de: 'deu', en: 'eng', fr: 'fra', fre: 'fra', es: 'spa', it: 'ita', pt: 'por', nl: 'nld', dut: 'nld', pl: 'pol', tr: 'tur', ru: 'rus', ja: 'jpn', ko: 'kor', zh: 'zho', chi: 'zho' };
export const languageChoice = (code: string | null): string => {
  const c = (code ?? '').toLowerCase();
  return ALIASES[c] ?? c;
};

/** Which choice of a track counts for the next title too: two switches of the account as one row. */
export type Keep = 'both' | 'audio' | 'subtitles' | 'off';
export const KEEPS: { id: Keep; label: string }[] = [
  { id: 'both', label: 'Ton und Untertitel' },
  { id: 'audio', label: 'Nur Ton' },
  { id: 'subtitles', label: 'Nur Untertitel' },
  { id: 'off', label: 'Aus' }
];
type Kept = { rememberAudioSelections: boolean; rememberSubtitleSelections: boolean };
export const keeps = (v: Kept): Keep => (v.rememberAudioSelections ? (v.rememberSubtitleSelections ? 'both' : 'audio') : v.rememberSubtitleSelections ? 'subtitles' : 'off');
export const keepPatch = (k: Keep): Kept => ({ rememberAudioSelections: k === 'both' || k === 'audio', rememberSubtitleSelections: k === 'both' || k === 'subtitles' });

export const MIN_PASSWORD = 8;

export type PasswordProblem = 'current' | 'short' | 'same' | 'repeat' | null;
/** The first thing that is wrong with a password form; the server checks again. */
export function passwordProblem(current: string, next: string, repeat: string, needsCurrent = true): PasswordProblem {
  if (needsCurrent && current === '') return 'current';
  if (next.length < MIN_PASSWORD) return 'short';
  if (needsCurrent && next === current) return 'same';
  if (next !== repeat) return 'repeat';
  return null;
}

export const passwordText = (p: Exclude<PasswordProblem, null>): string =>
  ({
    current: t('Gib dein jetziges Passwort ein.'),
    short: t('Das neue Passwort braucht mindestens {n} Zeichen.', { n: MIN_PASSWORD }),
    same: t('Das neue Passwort muss sich vom jetzigen unterscheiden.'),
    repeat: t('Die beiden neuen Passwörter sind nicht gleich.')
  })[p];

/** A refused save in German: 403 = the current password is wrong; 429 = too many tries. */
export function passwordError(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.kind === 'offline') return t('Keine Verbindung. Versuch es gleich noch mal.');
    if (e.retryAfter > 0 || e.code === 'rate_limited') return t('Zu viele Versuche. Warte kurz und versuch es noch mal.');
    if (e.code === 'forbidden') return t('Das jetzige Passwort stimmt nicht.');
    if (e.code === 'invalid_request') return t('Dieses Passwort geht nicht. Nimm ein längeres.');
  }
  return t('Das hat nicht geklappt. Versuch es noch mal.');
}

/** The easy PIN: 4 to 6 digits (the server's rule). */
export const validPin = (pin: string): boolean => /^\d{4,6}$/.test(pin);
export type PinProblem = 'digits' | 'repeat' | null;
export function pinProblem(pin: string, repeat: string): PinProblem {
  if (!validPin(pin)) return 'digits';
  return pin === repeat ? null : 'repeat';
}
export const pinText = (p: Exclude<PinProblem, null>): string =>
  ({ digits: t('Die PIN besteht aus 4 bis 6 Ziffern.'), repeat: t('Die beiden PINs sind nicht gleich.') })[p];

/** A refused PIN save in German: 403 = the password is wrong; 429 = too many tries. */
export function pinError(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.kind === 'offline') return t('Keine Verbindung. Versuch es gleich noch mal.');
    if (e.retryAfter > 0 || e.code === 'rate_limited') return t('Zu viele Versuche. Warte kurz und versuch es noch mal.');
    if (e.code === 'forbidden') return t('Das Passwort stimmt nicht.');
    if (e.code === 'invalid_request') return t('Die PIN besteht aus 4 bis 6 Ziffern.');
  }
  return t('Das hat nicht geklappt. Versuch es noch mal.');
}

/** The picture the user picked: only what the server takes, at most 5 MiB. */
export const AVATAR_TYPES = ['image/jpeg', 'image/png', 'image/webp'];
export const AVATAR_MAX = 5 * 1024 * 1024;
export function avatarProblem(file: { type: string; size: number }): string | null {
  if (!AVATAR_TYPES.includes(file.type)) return t('Nimm ein Bild als JPEG, PNG oder WebP.');
  if (file.size > AVATAR_MAX) return t('Das Bild ist größer als 5 MB.');
  return null;
}

/** A save that ends in a page reload (the language) leaves a mark, so the new page can still say "Gespeichert". */
const SAVED_KEY = 'swiftly.settings-saved';
type Mem = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
export function markSaved(store: Mem): void {
  try {
    store.setItem(SAVED_KEY, '1');
  } catch {
    /* no storage: the note is only skipped */
  }
}
export function takeSaved(store: Mem): boolean {
  try {
    const was = store.getItem(SAVED_KEY) === '1';
    if (was) store.removeItem(SAVED_KEY);
    return was;
  } catch {
    return false;
  }
}
