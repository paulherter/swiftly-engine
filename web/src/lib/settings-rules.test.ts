import { describe, expect, it } from 'vitest';
import { ApiError } from './api/core';
import { t } from './i18n';
import { chooseLang } from './i18n/lang';
import { avatarProblem, languageChoice, MEDIA_LANGUAGES, passwordError, passwordProblem, passwordText, pinError, pinProblem, validPin, SUBTITLE_MODES, markSaved, takeSaved } from './settings-rules';

describe('password form', () => {
  it('names the first problem', () => {
    expect(passwordProblem('', 'longenough1', 'longenough1')).toBe('current');
    expect(passwordProblem('old-pass', 'short', 'short')).toBe('short');
    expect(passwordProblem('same-pass-1', 'same-pass-1', 'same-pass-1')).toBe('same');
    expect(passwordProblem('old-pass', 'longenough1', 'longenough2')).toBe('repeat');
    expect(passwordProblem('old-pass', 'longenough1', 'longenough1')).toBeNull();
  });
  it('needs no current password for an account without one', () => {
    expect(passwordProblem('', 'longenough1', 'longenough1', false)).toBeNull();
  });
  it('reads server answers in German', () => {
    expect(passwordError(new ApiError('server', 'x', 'forbidden'))).toBe(t('Das jetzige Passwort stimmt nicht.'));
    expect(passwordError(new ApiError('server', 'x', 'rate_limited', 30))).toBe(t('Zu viele Versuche. Warte kurz und versuch es noch mal.'));
    expect(passwordError(new ApiError('offline', 'x'))).toBe(t('Keine Verbindung. Versuch es gleich noch mal.'));
    expect(passwordError(new Error('?'))).toBe(t('Das hat nicht geklappt. Versuch es noch mal.'));
    expect(passwordText('short')).toContain('8');
  });
});

describe('choices', () => {
  it('offers the five Jellyfin subtitle modes', () => {
    expect(SUBTITLE_MODES.map((m) => m.id).sort()).toEqual(['Always', 'Default', 'None', 'OnlyForced', 'Smart']);
  });
  it('maps older language codes to a choice', () => {
    expect(languageChoice('ger')).toBe('deu');
    expect(languageChoice('DE')).toBe('deu');
    expect(languageChoice(null)).toBe('');
    expect(MEDIA_LANGUAGES.some((l) => l.id === languageChoice('eng'))).toBe(true);
  });
});

describe('picture and display language', () => {
  it('takes only JPEG, PNG, WebP up to 5 MB', () => {
    expect(avatarProblem({ type: 'image/png', size: 1000 })).toBeNull();
    expect(avatarProblem({ type: 'image/gif', size: 1000 })).not.toBeNull();
    expect(avatarProblem({ type: 'image/webp', size: 6 * 1024 * 1024 })).not.toBeNull();
  });
  it('prefers the saved language over the browser', () => {
    expect(chooseLang('en', 'de-DE')).toBe('en');
    expect(chooseLang('de', 'en-US')).toBe('de');
    expect(chooseLang(null, 'de-AT')).toBe('de');
    expect(chooseLang('auto', 'fr')).toBe('en');
  });
});

describe('saved mark across a reload', () => {
  const mem = () => {
    const m = new Map<string, string>();
    return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
  };
  it('is read once after a language change reloaded the page', () => {
    const s = mem();
    expect(takeSaved(s)).toBe(false);
    markSaved(s);
    expect(takeSaved(s)).toBe(true);
    expect(takeSaved(s)).toBe(false);
  });
  it('survives a storage that throws', () => {
    const bad = { getItem: () => { throw new Error('x'); }, setItem: () => { throw new Error('x'); }, removeItem: () => { throw new Error('x'); } };
    expect(() => markSaved(bad)).not.toThrow();
    expect(takeSaved(bad)).toBe(false);
  });
});

describe('easy PIN', () => {
  it('is 4 to 6 digits', () => {
    expect(validPin('1234')).toBe(true);
    expect(validPin('123456')).toBe(true);
    expect(validPin('123')).toBe(false);
    expect(validPin('1234567')).toBe(false);
    expect(validPin('12a4')).toBe(false);
    expect(validPin('')).toBe(false);
  });
  it('names the first problem', () => {
    expect(pinProblem('12', '12')).toBe('digits');
    expect(pinProblem('1234', '1235')).toBe('repeat');
    expect(pinProblem('1234', '1234')).toBeNull();
  });
  it('says what a refusal means', () => {
    expect(pinError(new ApiError('server', 'x', 'forbidden'))).toBe(t('Das Passwort stimmt nicht.'));
    expect(pinError(new ApiError('offline', 'x'))).toBe(t('Keine Verbindung. Versuch es gleich noch mal.'));
    expect(pinError(new Error('boom'))).toBe(t('Das hat nicht geklappt. Versuch es noch mal.'));
  });
});
