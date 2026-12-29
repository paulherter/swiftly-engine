import { describe, expect, it } from 'vitest';
import { musicBody, musicForm, musicHas, musicQuotaBody, musicWith, parseDays } from './music-rights';

describe('music rights bits', () => {
  it('switch one bit without touching the others', () => {
    expect(musicWith(1, 8, true)).toBe(9);
    expect(musicWith(9, 1, false)).toBe(8);
    expect(musicHas(9, 8)).toBe(true);
    expect(musicHas(1, 2)).toBe(false);
  });
});

describe('music rights form', () => {
  it('reads the server answer, no limit as an empty field', () => {
    expect(musicForm({ perm: 1, quotaAlbums: null, quotaDays: 7, quotaInherit: false })).toEqual({ perm: 1, inherit: false, albums: '', days: '7' });
    expect(musicForm({ perm: 9, quotaAlbums: 10, quotaDays: 7, quotaInherit: true }).albums).toBe('10');
  });
  it('sends only the bits while the limit follows everybody', () => {
    expect(musicBody({ perm: 3, inherit: true, albums: 'x', days: '0' })).toEqual({ perm: 3, quotaInherit: true });
  });
  it('sends an own limit, empty means no limit', () => {
    expect(musicBody({ perm: 1, inherit: false, albums: '5', days: '14' })).toEqual({ perm: 1, quotaInherit: false, quotaAlbums: 5, quotaDays: 14 });
    expect(musicBody({ perm: 1, inherit: false, albums: '', days: '7' })).toEqual({ perm: 1, quotaInherit: false, quotaAlbums: null, quotaDays: 7 });
  });
  it('names a wrong field', () => {
    expect(musicBody({ perm: 1, inherit: false, albums: 'a', days: '7' })).toEqual({ problem: 'numbers' });
    expect(musicBody({ perm: 1, inherit: false, albums: '1', days: '0' })).toEqual({ problem: 'days' });
    expect(musicBody({ perm: 1, inherit: false, albums: '1', days: '' })).toEqual({ problem: 'days' });
  });
});

describe('music default quota', () => {
  it('days stay between 1 and 3650', () => {
    expect(parseDays('3650')).toBe(3650);
    expect(parseDays('3651')).toBeUndefined();
    expect(parseDays('1.5')).toBeUndefined();
  });
  it('builds the body', () => {
    expect(musicQuotaBody('10', '7')).toEqual({ albums: 10, days: 7 });
    expect(musicQuotaBody('', '7')).toEqual({ albums: null, days: 7 });
    expect(musicQuotaBody('-1', '7')).toEqual({ problem: 'numbers' });
    expect(musicQuotaBody('1', '9999')).toEqual({ problem: 'days' });
  });
});
