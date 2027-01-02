import { describe, expect, it } from 'vitest';
import { noticeAge, noticeHref, noticePage, noticeSign, noticeText, unreadBadge } from './notices';

const tr = (s: string, v: Record<string, string | number> = {}) => s.replace(/\{(\w+)\}/g, (_, k) => String(v[k]));

describe('notice text', () => {
  it('names the account that ended, and leads to where it is linked again', () => {
    expect(noticeText({ event: 'account_refused', args: { service: 'Last.fm' } }, tr)).toEqual({ title: 'Last.fm ist nicht mehr verbunden', sub: '' });
  });
  it('words a request and keeps the artist as second line', () => {
    expect(noticeText({ event: 'request_available', args: { title: 'Dune' } }, tr)).toEqual({ title: '„Dune“ ist jetzt da', sub: '' });
    expect(noticeText({ event: 'music_request_declined', args: { title: 'Kid A', artist: 'Radiohead' } }, tr)).toEqual({ title: '„Kid A“ wurde abgelehnt', sub: 'Radiohead' });
  });
  it('a failed request names the reason', () => {
    expect(noticeText({ event: 'request_failed', args: { title: 'X', reason: 'Nicht gefunden' } }, tr).sub).toBe('Nicht gefunden');
    expect(noticeText({ event: 'music_request_failed', args: { title: 'X', reason: 'Lidarr does not know this album.' } }, tr).sub).toBe('Lidarr kennt dieses Album nicht.');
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
    expect(noticeText({ event: 'plugin_message', args: { plugin: 'Watched films', text: 'Done' } }, tr)).toEqual({ title: 'Watched films', sub: 'Done' });
    expect(noticeHref({ event: 'password_needed', itemId: null, requestId: null, issueId: null })).toBe('/settings/people');
    expect(noticeHref({ event: 'update_available', itemId: null, requestId: null, issueId: null })).toBe('/settings/system');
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
  it('opens the page of the title, music never as a film', () => {
    const none = { itemId: null, tmdbId: null, mbid: null, poster: null, pictureUrl: null };
    const n = (event: string, about: object, more: object = {}) => ({ event, itemId: null, requestId: 'r', issueId: null, about: { ...none, ...about } as never, ...more });
    expect(noticePage(n('request_available', { kind: 'movie', itemId: 'i', tmdbId: 5 }))).toEqual({ page: 'item', id: 'i' });
    expect(noticePage(n('request_available', { kind: 'movie', tmdbId: 5 }))).toEqual({ page: 'request', kind: 'movie', id: '5', request: 'r' });
    // Declined with some of the show here: the reason stands on the page of the request.
    expect(noticePage(n('request_declined', { kind: 'series', itemId: 'i', tmdbId: 5 }))).toEqual({ page: 'request', kind: 'tv', id: '5', request: 'r' });
    expect(noticePage(n('music_request_available', { kind: 'album', itemId: 'i', mbid: 'm' }))).toEqual({ page: 'album', id: 'i' });
    expect(noticePage(n('music_request_available', { kind: 'track', itemId: 'i', mbid: 'm' }))).toEqual({ page: 'album', id: 'i' });
    expect(noticePage(n('music_request_available', { kind: 'artist', itemId: 'i', mbid: 'm' }))).toEqual({ page: 'artist', id: 'i' });
    expect(noticePage(n('music_request_failed', { kind: 'album', mbid: 'm' }))).toEqual({ page: 'outAlbum', mbid: 'm' });
    expect(noticePage(n('music_request_failed', { kind: 'artist', mbid: 'm' }))).toEqual({ page: 'outArtist', mbid: 'm' });
    expect(noticePage(n('new_album', { kind: 'artist', itemId: 'a' }, { itemId: 'a', requestId: null }))).toEqual({ page: 'artist', id: 'a' });
    // A song of nowhere, a request to decide on, music that is off: the list, or nothing.
    expect(noticePage(n('music_request_failed', { kind: 'track', mbid: 'm' }))).toBeNull();
    expect(noticePage(n('music_request_pending', { kind: 'album', mbid: 'm' }))).toBeNull();
    expect(noticePage(n('new_album', { kind: 'album', itemId: 'i' }), false)).toBeNull();
    expect(noticePage(n('issue_resolved', { kind: 'movie', itemId: 'i', tmdbId: 5 }, { requestId: null, issueId: 'x' }))).toBeNull();
    // An engine before that.
    expect(noticeHref({ event: 'new_album', itemId: 'a', requestId: null, issueId: null })).toBe('/music/artist/[id]');
    expect(noticeHref({ event: 'new_album', itemId: 'a', requestId: null, issueId: null }, false)).toBeNull();
  });
  it('has the sign of its kind', () => {
    const sign = (event: string, kind?: string) => noticeSign({ event, about: kind ? ({ kind } as never) : null });
    expect([sign('music_request_failed', 'artist'), sign('music_request_failed'), sign('new_album', 'album')]).toEqual(['person', 'music', 'music']);
    expect([sign('request_failed', 'series'), sign('new_episode'), sign('request_failed', 'movie'), sign('request_failed')]).toEqual(['tv', 'tv', 'film', 'film']);
    expect([sign('update_available'), sign('test'), sign('password_needed')]).toEqual(['bell', 'bell', 'people']);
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
