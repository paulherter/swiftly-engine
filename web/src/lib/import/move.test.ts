import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '../api/core';
import type { ImportReport, LibrariesReport } from '../api/import';

vi.mock('../i18n', () => ({ lang: 'de', t: (s: string, v: Record<string, unknown> = {}) => s.replace(/\{(\w+)\}/g, (_, k: string) => String(v[k])) }));
const { isFrom, isThrough, readKept, stillToTake, whyMove, whyNot } = await import('./move');

const plan = (...l: [string, string][]) => ({ libraries: l.map(([source, action]) => ({ source, action })) }) as unknown as LibrariesReport;
const report = (users: number, data: number) => ({ users: { created: users }, data: { created: data } }) as unknown as ImportReport;

describe('a move over a reload', () => {
  it('only goes on from a step that was started', () => {
    expect(readKept(null)).toBeNull();
    expect(readKept('{')).toBeNull();
    expect(readKept('{"phase":"found"}')).toBeNull();
    expect(readKept('{"phase":"scan"}')?.phase).toBe('scan');
  });
  it('is through when nothing is left to take', () => {
    expect(stillToTake(plan(['a', 'create'], ['b', 'keep']), [])).toBe(true);
    expect(stillToTake(plan(['a', 'create'], ['b', 'keep']), ['a'])).toBe(false);
    expect(isThrough(report(0, 0))).toBe(true);
    expect(isThrough(report(1, 0))).toBe(false);
    expect(isThrough(report(0, 4))).toBe(false);
  });
});
it('says shortly why a server was not found', () => {
  const no = (m: string) => new ApiError('server', m, 'invalid', 0, 400);
  expect(whyNot(no('the server refused the token: it must be an administrator API key'), 'jellyfin', false)).toBe('Schlüssel passt nicht');
  expect(whyNot(no('the server refused the token: use the X-Plex-Token'), 'plex', false)).toBe('Token passt nicht');
  expect(whyNot(no('this server needs Emby Premiere for this part of its API'), 'emby', false)).toBe('Braucht Emby Premiere');
  expect(whyNot(no('not found: this is not the address'), 'emby', false)).toBe('Antwortet nicht');
  expect(whyNot(no('no such file'), 'jellyfin', true)).toContain('Ordner import');
});
it('knows the old servers', () => {
  expect(isFrom('plex')).toBe(true);
  expect(isFrom('toString')).toBe(false);
});
it('says the real reason of a failed move in a sentence', () => {
  const no = (m: string, code = 'invalid_request', status = 400) => new ApiError('server', m, code, 0, status);
  const why = (m: string) => whyMove(no(m), 'jellyfin', false);
  expect(why('the server refused the token: it must be an administrator API key')).toContain('Schlüssel passt nicht');
  expect(whyMove(no('the server refused the token: use the X-Plex-Token'), 'plex', false)).toContain('Token passt nicht');
  expect(why('the server took too long to answer')).toContain('Jellyfin braucht zu lange');
  expect(why('the server can not be reached: error sending request')).toContain('nicht localhost');
  expect(whyMove(no('the server did not answer: error sending request'), 'plex', false)).toContain('Plex ist unter dieser Adresse nicht erreichbar');
  expect(why('the connection to the server broke off: x')).toContain('abgebrochen');
  expect(why('the server answered with status 500')).toBe('Jellyfin antwortet mit Fehler 500.');
  expect(why('the server did not answer with JSON')).toBe('Unter dieser Adresse antwortet kein Jellyfin.');
  expect(why('something new')).toContain('something new');
  // Beta 1: an answer without a word became „Versuch es noch mal“.
  expect(whyMove(no('HTTP 408', '', 408), 'jellyfin', false)).toContain('408');
  expect(whyMove(no('Auf dem Server ist etwas schiefgelaufen. Versuch es noch mal.', 'internal', 500), 'jellyfin', false)).toContain('Log');
  expect(whyMove(no('no such file'), 'jellyfin', true)).toContain('Ordner import');
});
