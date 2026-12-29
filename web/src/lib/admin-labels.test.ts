import { describe, expect, it } from 'vitest';
import { databaseNotes, lightLine, playingLine, proxyTitle } from './admin-labels';

const tr = (s: string, v: Record<string, string | number> = {}) => s.replace(/\{(\w+)\}/g, (_, k) => String(v[k]));

describe('playingLine', () => {
  it('an episode says season and episode', () => expect(playingLine({ season: 1, episode: 4 }, tr)).toBe('S1 · F4'));
  it('a track says artist and album, never S1 · F4', () => expect(playingLine({ artist: 'Mine', album: 'Songs', year: 2020 }, tr)).toBe('Mine · Songs'));
  it('a movie says the year', () => expect(playingLine({ year: 1999 }, tr)).toBe('1999'));
});

describe('lightLine', () => {
  const base = { id: 'backup', status: 'green', line: '1 verified, newest 0 h old' };
  it('says what is wrong with the second place for backups', () => {
    expect(lightLine({ ...base, id: 'backup_second', code: 'second_full', args: { path: '/backups', count: '0' } }, tr)).toBe('/backups ist voll');
  });
  it('says that home and outside look the same, with both ways out', () => {
    const line = lightLine({ ...base, id: 'home', code: 'home_unsure' }, tr);
    expect(line).toMatch(/^In den letzten 7 Tagen sah der Server bei jemandem nicht/);
    expect(line).toMatch(/spätestens nach einer Woche\.$/);
    expect(line).toMatch(/Gib den Konten ein Passwort.*echte Adresse ankommt/);
  });
  it('names a proxy that is not listed or says nothing, with the way out', () => {
    const proxy = (code: string) => ({ ...base, id: 'proxy', code, args: { address: '192.168.1.10' } });
    expect(proxyTitle(proxy('proxy_unlisted'), tr)).toBe('Proxy 192.168.1.10 ist nicht eingetragen');
    expect(lightLine(proxy('proxy_unlisted'), tr)).toMatch(/Trag 192\.168\.1\.10 unter trusted_proxies/);
    expect(proxyTitle(proxy('proxy_quiet'), tr)).toBe('Proxy 192.168.1.10 sagt nicht, wer kommt');
    expect(lightLine(proxy('proxy_quiet'), tr)).toMatch(/X-Forwarded-For/);
    expect(proxyTitle(proxy('proxy_range'), tr)).toBe('Proxy 192.168.1.10 steht in einem zu großen Bereich');
    expect(lightLine(proxy('proxy_range'), tr)).toMatch(/Trag statt des Bereichs 192\.168\.1\.10/);
  });
  it('words a coded light in German', () => {
    expect(lightLine({ ...base, code: 'backup_ok', args: { count: '1', hours: '0' } }, tr)).toBe('1 geprüft, die neueste ist 0 Std. alt');
  });
  it('says that titles or a media folder are gone', () => {
    expect(lightLine({ ...base, id: 'media', code: 'media_vanished' }, tr)).toBe('Viele Titel sind verschwunden. Ist das Laufwerk verbunden?');
    expect(lightLine({ ...base, id: 'media', code: 'media_offline' }, tr)).toBe('Der Medienordner ist nicht erreichbar. Prüfe, ob die Platte oder das Netzlaufwerk läuft.');
  });
  it('falls back to the engine line without a code', () => expect(lightLine(base, tr)).toBe(base.line));
});

describe('databaseNotes', () => {
  it('says that a backup took the place of the database, and that its date is doubtful', () => {
    const notes = databaseNotes([{ id: 'backup_dates_doubtful' }, { id: 'database_damaged' }, { id: 'database_restored' }], tr);
    expect(notes).toHaveLength(2);
    expect(notes[0]).toContain('eine Sicherung eingesetzt');
    expect(notes[1]).toContain('Datum in der Zukunft');
  });
  it('says nothing about other problems, or when the server sends none', () => {
    expect(databaseNotes([{ id: 'media_vanished' }, { id: 'update_undone' }], tr)).toEqual([]);
    expect(databaseNotes(undefined, tr)).toEqual([]);
  });
});
