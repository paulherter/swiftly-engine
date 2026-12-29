import { describe, expect, it } from 'vitest';
import { ApiError } from '../api/core';
import { afterError, afterTest, canSaveSeerr, canTest, cleanUrl, edited, isOpen } from './seerr';

describe('seerr', () => {
  it('cleans urls', () => {
    expect(cleanUrl(' http://seerr:5055/ ')).toBe('http://seerr:5055');
    expect(cleanUrl('javascript:alert(1)')).toBeNull();
  });
  it('says when a key would travel in the open', () => {
    expect(isOpen(cleanUrl('192.168.1.5:8096')!)).toBe(true);
    expect(isOpen('HTTP://example.com')).toBe(true);
    expect(isOpen('https://example.com')).toBe(false);
  });
  it('knows an address at home without http://, and asks for it everywhere else', () => {
    expect(cleanUrl('seerr:5055')).toBe('http://seerr:5055');
    expect(cleanUrl('192.168.1.5:8096/')).toBe('http://192.168.1.5:8096');
    expect(cleanUrl('172.20.0.3')).toBe('http://172.20.0.3');
    expect(cleanUrl('nas.fritz.box:8096/jellyfin')).toBe('http://nas.fritz.box:8096/jellyfin');
    for (const no of ['example.com', 'example.com:8096', '172.32.0.1:80', '8.8.8.8', 'seerr', 'ftp://seerr:21', '192.168.1.5.example.com', 'user:1@example.com']) expect(cleanUrl(no), no).toBeNull();
    expect(cleanUrl('javascript:alert(1)')).toBeNull();
  });
  it('test gate and save gate', () => {
    expect(canTest({ kind: 'idle' }, 'http://a:1', 'k')).toBe(true);
    expect(canTest({ kind: 'idle' }, 'http://a:1', ' ')).toBe(false);
    expect(canTest({ kind: 'testing' }, 'http://a:1', 'k')).toBe(false);
    expect(canSaveSeerr(afterTest({ ok: true, version: '3.2' }))).toBe(true);
    expect(afterTest({ ok: false, reason: 'key' })).toEqual({ kind: 'bad', reason: 'key' });
    expect(canSaveSeerr(edited(afterTest({ ok: true })))).toBe(false);
    expect(afterError(new ApiError('offline', 'x')).kind).toBe('offline');
  });
  it('keeps the old-Jellyfin hint and its fix address, and still allows saving', () => {
    const s = afterTest({ ok: true, version: '3.2', pointsAtOldJellyfin: true, hint: 'old_jellyfin', fixUrl: 'http://swiftly-engine:8096' });
    expect(s).toEqual({ kind: 'ok', version: '3.2', old: { fixUrl: 'http://swiftly-engine:8096' } });
    expect(canSaveSeerr(s)).toBe(true);
    expect(afterTest({ ok: true, pointsAtOldJellyfin: true })).toMatchObject({ old: {} });
    expect(afterTest({ ok: true, pointsAtOldJellyfin: false })).toMatchObject({ old: undefined });
  });
});
