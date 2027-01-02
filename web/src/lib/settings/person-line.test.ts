import { describe, expect, it } from 'vitest';
import type { Person } from '../api/admin';
import { t } from '../i18n';
import { personLine } from './person-line';

const who = (over: Partial<Person>) => ({ isAdmin: false, isDisabled: false, lockedUntil: null, lastLoginAt: null, passwordMissing: false, devices: [], ...over }) as unknown as Person;

describe('the line under a name', () => {
  it('says of everybody who waits for a link that they were invited, administrators too', () => {
    expect(personLine(who({ passwordMissing: true }))).toBe(t('Eingeladen'));
    expect(personLine(who({ isAdmin: true, passwordMissing: true }))).toBe(`${t('Administrator')} · ${t('Eingeladen')}`);
    expect(personLine(who({ isAdmin: true }))).toBe(t('Administrator'));
    expect(personLine(who({}))).toBe(t('Noch nie angemeldet'));
  });
  it('says what the day under a name means', () => {
    expect(personLine(who({ lastLoginAt: Date.now() - 3 * 3_600_000 }))).toMatch(/^Last here: .*3/);
  });
});
