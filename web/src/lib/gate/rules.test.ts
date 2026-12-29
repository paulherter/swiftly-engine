import { describe, expect, it } from 'vitest';
import { t } from '../i18n';
import { ApiError } from '../api/core';
import { clock, firstPage, pageOf, pinOnly, refused } from './rules';

const ben = { id: 'p2', name: 'Ben', hasPassword: true, hasPin: false, hasAvatar: false };

describe('which page comes first', () => {
  it('faces at home, name and password from outside (the server names nobody)', () => {
    expect(firstPage([ben])).toBe('who');
    expect(firstPage([])).toBe('name');
  });
  it('a PIN goes before the password; without both the person is in', () => {
    expect(pageOf({ ...ben, hasPin: true })).toBe('pin');
    expect(pageOf(ben)).toBe('password');
    expect(pageOf({ ...ben, hasPassword: false })).toBe('open');
  });
});

describe('the PIN', () => {
  it('takes digits only, six at most', () => expect(pinOnly('12a3 4-56789')).toBe('123456'));
});

describe('a refused sign-in', () => {
  const no = (status: number, code: string, retryAfter?: number) => Object.assign(Object.create(ApiError.prototype) as ApiError, { status, code, retryAfter, kind: 'http', message: '' });
  it('says what was wrong for each way in', () => {
    const e = no(401, 'invalid_credentials');
    expect(refused(e, 'pin').text).toBe(t('Die PIN passt nicht.'));
    expect(refused(e, 'password').text).toBe(t('Das Passwort passt nicht. Groß- und Kleinschreibung zählt.'));
    expect(refused(e, 'name').text).toBe(t('Name oder Passwort stimmt nicht.'));
  });
  it('waits as long as the server says', () => {
    expect(refused(no(429, 'rate_limited', 899), 'pin').wait).toBe(899);
    expect(refused(no(429, 'rate_limited'), 'pin').wait).toBe(15);
    expect(refused(no(503, 'overloaded'), 'pin').wait).toBe(0);
  });
  it('shows minutes and seconds', () => {
    expect(clock(899)).toBe('14:59');
    expect(clock(5)).toBe('0:05');
  });
});
