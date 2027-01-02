import { describe, expect, it } from 'vitest';
import type { Deletion } from './api/types';
import { deletionRows, deletionWord } from './deletions';
import { noticeHref, noticePage, noticeText } from './notices';
import { noticeGroups } from './settings/notice-rules';
import { aboutPicked } from './title/delete-rules';

const d = (id: string, state: Deletion['state'], updatedAt = 1): Deletion => ({ id, itemId: 'i', kind: 'movie', tmdbId: 1, title: 'X', year: 2000, state, seasons: [], own: true, reason: null, answer: null, createdAt: 1, updatedAt });
const tr = (s: string, v: Record<string, string | number> = {}) => s.replace(/\{(\w+)\}/g, (_, k: string) => String(v[k]));

describe('wishes for a title to be deleted', () => {
  it('what is open waits for who decides, nobody else; taken back is gone', () => {
    const l = [d('a', 'open'), d('a', 'open'), d('b', 'declined', 5), d('c', 'withdrawn')];
    const ids = (manage: boolean) => Object.values(deletionRows(l, manage)).map((x) => x.map((y) => y.id));
    expect(ids(true)).toEqual([['a'], ['b']]);
    expect(ids(false)).toEqual([[], ['b', 'a']]);
    expect(deletionWord(d('b', 'declined')).tone).toBe('bad');
  });
  it('notices say it as the server does and lead to the wish', () => {
    const say = (event: string, args: object) => Object.values(noticeText({ event, args: { title: 'X', ...args } }, tr));
    expect(say('delete_request_pending', { actor: 'Ben', seasons: [1, 2] })).toEqual(['Löschen angefragt: X', 'Ben · Staffeln 1, 2']);
    expect(say('delete_request_done', { seasons: [1] })).toEqual(['„X“ wurde gelöscht', 'Staffel 1']);
    expect(say('delete_request_declined', { reason: 'mag ich' })).toEqual(['„X“ wird nicht gelöscht', 'mag ich']);
    const n = { event: 'delete_request_done', itemId: null, requestId: null, issueId: null, deleteRequestId: 'q', about: null };
    expect([noticePage(n), noticeHref(n)]).toEqual([null, '/requests']);
  });
  it('the settings have them in the topics of the requests', () => {
    const where = noticeGroups({ admin: true, requests: true }).flatMap((g) => g.rows).flatMap((r) => r.loud.filter((e) => e.startsWith('delete_')).map((e) => [r.id, e]));
    expect(where).toEqual([['mine', 'delete_request_done'], ['mine', 'delete_request_declined'], ['asked', 'delete_request_pending']]);
  });
  it('a yes starts with the seasons that were asked for', () => {
    const part = (season: number | null, files = 1) => ({ id: `s${season}`, season, possible: true, files, quality: 'hd' });
    const data = { item: { kind: 'series' }, parts: [part(1), part(2), part(3, 0)] } as unknown as Parameters<typeof aboutPicked>[0];
    expect(aboutPicked(data, { seasons: [2, 3] })).toEqual(['s2']);
    expect(aboutPicked(data, { seasons: [] })).toEqual(['s1', 's2']);
  });
});
