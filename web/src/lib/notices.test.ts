import { describe, expect, it } from 'vitest';
import { noticeAge, noticeHref, noticeText, unreadBadge } from './notices';

const tr = (s: string, v: Record<string, string | number> = {}) => s.replace(/\{(\w+)\}/g, (_, k) => String(v[k]));

describe('notice text', () => {
  it('words a request and keeps the artist as second line', () => {
    expect(noticeText({ event: 'request_available', args: { title: 'Dune' } }, tr)).toEqual({ title: '„Dune“ ist jetzt da', sub: '' });
    expect(noticeText({ event: 'music_request_declined', args: { title: 'Kid A', artist: 'Radiohead' } }, tr)).toEqual({ title: '„Kid A“ wurde abgelehnt', sub: 'Radiohead' });
  });
  it('a failed request names the reason', () => {
    expect(noticeText({ event: 'request_failed', args: { title: 'X', reason: 'Nicht gefunden' } }, tr).sub).toBe('Nicht gefunden');
  });
  it('new episode: code and name', () => {
    expect(noticeText({ event: 'new_episode', args: { title: 'Severance', subtitle: 'Hello', season: 2, episode: 3 } }, tr)).toEqual({ title: 'Neue Folge: Severance', sub: 'S2 · F3 · Hello' });
  });
  it('new album: the album with its artist, or the count when several came', () => {
    expect(noticeText({ event: 'new_album', args: { title: 'Brand New', artist: 'Band', count: 1 } }, tr)).toEqual({ title: 'Neues Album: Brand New', sub: 'Band' });
    expect(noticeText({ event: 'new_album', args: { title: 'Brand New', artist: 'Band', count: 3 } }, tr)).toEqual({ title: 'Neue Alben von Band', sub: '3 Alben' });
  });
  it('names the new version of the server', () => {
    expect(noticeText({ event: 'update_available', args: { version: '0.1.0-beta.2' } }, tr)).toEqual({ title: 'Neue Version vom Server: 0.1.0-beta.2', sub: '' });
  });
  it('names who needs an invitation link after the update, and opens the people', () => {
    expect(noticeText({ event: 'password_needed', args: { count: 2, names: 'Anna, Ben' } }, tr)).toEqual({ title: '2 Personen brauchen einen Einladungslink', sub: 'Anna, Ben' });
    expect(noticeText({ event: 'password_needed', args: { count: 1, names: 'Anna' } }, tr)).toEqual({ title: 'Eine Person braucht einen Einladungslink', sub: 'Anna' });
    expect(noticeHref({ event: 'password_needed', itemId: null, requestId: null, issueId: null })).toBe('/settings/people');
  });
  it('every notice the server can send has words of its own', () => {
    // The list of NOTICE_EVENTS in crates/engine-domain/src/notify.rs.
    const all = ['request_approved', 'request_available', 'request_declined', 'request_failed', 'request_pending', 'music_request_approved', 'music_request_available', 'music_request_declined', 'music_request_failed', 'issue_created', 'issue_comment', 'issue_resolved', 'new_episode', 'new_album', 'update_available', 'password_needed'];
    expect(all.filter((event) => noticeText({ event, args: { title: 'X' } }, tr).title === 'Neue Mitteilung')).toEqual([]);
    expect(noticeText({ event: 'request_pending', args: { title: 'Dune', year: 2021 } }, tr)).toEqual({ title: 'Neue Anfrage: Dune', sub: '' });
  });
  it('survives missing args and unknown events', () => {
    expect(noticeText({ event: 'issue_created', args: {} }, tr).title).toBe('Neues Problem: Ohne Titel');
    expect(noticeText({ event: 'something_new', args: {} }, tr).title).toBe('Neue Mitteilung');
  });
});

describe('notice target and age', () => {
  it('opens the title first, then problems, then requests', () => {
    expect(noticeHref({ itemId: 'a', requestId: 'r', issueId: null })).toBe('/item/[id]');
    expect(noticeHref({ itemId: null, requestId: 'r', issueId: 'i' })).toBe('/issues');
    expect(noticeHref({ itemId: null, requestId: 'r', issueId: null })).toBe('/requests');
    expect(noticeHref({ event: 'music_request_available', itemId: null, requestId: 'r', issueId: null })).toBe('/music/requests');
    expect(noticeHref({ event: 'music_request_available', itemId: null, requestId: 'r', issueId: null }, false)).toBeNull();
    expect(noticeHref({ event: 'request_available', itemId: null, requestId: 'r', issueId: null }, false)).toBe('/requests');
    expect(noticeHref({ itemId: null, requestId: null, issueId: null })).toBeNull();
  });
  it('is relative for the first week, then a date', () => {
    const now = Date.UTC(2026, 11, 4, 12);
    expect(noticeAge(now - 20_000, now, tr, 'de')).toBe('gerade eben');
    expect(noticeAge(now - 5 * 60_000, now, tr, 'de')).toBe('vor 5 Min.');
    expect(noticeAge(now - 3 * 3_600_000, now, tr, 'de')).toBe('vor 3 Std.');
    expect(noticeAge(now - 26 * 3_600_000, now, tr, 'de')).toBe('gestern');
    expect(noticeAge(now - 3 * 86_400_000, now, tr, 'de')).toBe('vor 3 Tagen');
    expect(noticeAge(now - 30 * 86_400_000, now, tr, 'en')).toMatch(/2026/);
  });
  it('badge caps at 9+', () => {
    expect([0, 3, 9, 10, 250].map(unreadBadge)).toEqual(['', '3', '9', '9+', '9+']);
  });
});
