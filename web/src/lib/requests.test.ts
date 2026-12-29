import { describe, expect, it } from 'vitest';
import { t } from './i18n';
import type { DiscoverDetail, RequestRow } from './api/types';
import { isPast, allThere, askWord, firstOpen, flipIn, pickRequest, seasonPicks, canKeep, isKept, keepNote, keptText, deletedText, removeSeasons, approveBody, askError, cleanReason, declineNote, editBody, isBlocked, isWaiting, limitText, parseLimit, REASON_MAX, serversFor, sortedBlocks, waitWords, type ArrChoice } from './requests';

const tv = { kind: 'tv' as const, seasons: [{ season: 1, state: 'pending', episodes: 8 }, { season: 2, state: 'pending', episodes: 8 }], profileId: 4, rootFolder: '/tv' };

describe('decline reason', () => {
  it('is nothing when empty', () => {
    expect(cleanReason('')).toBeUndefined();
    expect(cleanReason('  \n ')).toBeUndefined();
  });
  it('is trimmed and cut at 300 characters', () => {
    expect(cleanReason('  zu groß  ')).toBe('zu groß');
    expect(Array.from(cleanReason('ä'.repeat(500)) ?? '')).toHaveLength(REASON_MAX);
    expect(cleanReason('😀'.repeat(400))).toBe('😀'.repeat(REASON_MAX));
  });
  it('shows to the requester only on a declined request', () => {
    expect(declineNote({ state: 'declined', error: ' Gibt es schon. ' })).toBe('Gibt es schon.');
    expect(declineNote({ state: 'declined', error: null })).toBe('');
    expect(declineNote({ state: 'failed', error: 'connect refused' })).toBe('');
  });
});

describe('edit', () => {
  it('only a waiting request', () => {
    expect(isWaiting({ state: 'pending' })).toBe(true);
    expect(isWaiting({ state: 'approved' })).toBe(false);
  });
  it('sends nothing when nothing changed', () => {
    expect(editBody(tv, { seasons: [2, 1], profileId: 4, rootFolder: '/tv' })).toBeNull();
    expect(editBody(tv, { seasons: [1, 2], profileId: null, rootFolder: null })).toBeNull();
  });
  it('sends only what changed', () => {
    expect(editBody(tv, { seasons: [1], profileId: 4, rootFolder: '/tv' })).toEqual({ seasons: [1] });
    expect(editBody(tv, { seasons: [1, 2], profileId: 7, rootFolder: '/anime' })).toEqual({ profileId: 7, rootFolder: '/anime' });
  });
  it('a movie has no seasons', () => {
    expect(editBody({ ...tv, kind: 'movie', seasons: [] }, { seasons: [3], profileId: null, rootFolder: null })).toBeNull();
  });
});

describe('asking failed', () => {
  it('says the limit and when it frees up', () => {
    expect(askError({ kind: 'server', code: 'request_quota_exceeded', retryAfter: 7200 })).toContain(waitWords(7200));
    expect(askError({ code: 'request_quota_exceeded', retryAfter: 0 })).toBe(t('Dein Limit für Anfragen ist erreicht.'));
  });
  it('says blocked, offline, or plain', () => {
    expect(askError({ code: 'request_blocked' })).toBe(t('Diesen Titel kann man nicht anfragen.'));
    expect(askError({ kind: 'offline' })).toBe(t('Keine Verbindung. Versuch es gleich noch mal.'));
    expect(askError(new Error('x'))).toBe(t('Das hat nicht geklappt. Versuch es noch mal.'));
  });
  it('rounds waits up', () => {
    expect(waitWords(30)).toBe(t('{n} Min.', { n: 1 }));
    expect(waitWords(61)).toBe(t('{n} Min.', { n: 2 }));
    expect(waitWords(3601)).toBe(t('{n} Std.', { n: 2 }));
    expect(waitWords(86_400 * 2 + 1)).toBe(t('{n} Tagen', { n: 3 }));
    expect(waitWords(0)).toBe(t('gleich'));
  });
});

const svc = (o: Partial<ArrChoice>): ArrChoice => ({ id: 'a', kind: 'radarr', name: 'R', is4k: false, isDefault: false, reachable: true, profiles: [], rootFolders: [], tags: [], languageProfiles: [], ...o });

describe('approve with choices', () => {
  it('offers only matching, reachable servers, default first', () => {
    const all = [svc({ id: 'a' }), svc({ id: 'b', isDefault: true }), svc({ id: 'c', is4k: true }), svc({ id: 'd', kind: 'sonarr' }), svc({ id: 'e', reachable: false })];
    expect(serversFor({ kind: 'movie', is4k: false }, all).map((x) => x.id)).toEqual(['b', 'a']);
    expect(serversFor({ kind: 'tv', is4k: false }, all).map((x) => x.id)).toEqual(['d']);
    expect(serversFor({ kind: 'movie', is4k: true }, all).map((x) => x.id)).toEqual(['c']);
  });
  it('sends only what was chosen', () => {
    const none = { server: null, profile: null, root: null, tags: [], seasons: [], languageProfile: null };
    expect(approveBody({ kind: 'movie' }, none)).toEqual({});
    expect(approveBody({ kind: 'movie' }, { ...none, server: 's', profile: 3, root: '/m', tags: [5, 2], seasons: [1] })).toEqual({ server: 's', profile: 3, root: '/m', tags: [2, 5] });
    expect(approveBody({ kind: 'tv' }, { ...none, seasons: [2, 1], languageProfile: 1 })).toEqual({ seasons: [1, 2], languageProfile: 1 });
  });
});

describe('limits and blocklist', () => {
  it('parses a limit field', () => {
    expect(parseLimit('')).toBeNull();
    expect(parseLimit(' 5 ')).toBe(5);
    expect(parseLimit('0')).toBe(0);
    expect(parseLimit('-1')).toBeUndefined();
    expect(parseLimit('2.5')).toBeUndefined();
    expect(parseLimit('100001')).toBeUndefined();
    expect(limitText(null)).toBe('');
    expect(limitText(4)).toBe('4');
  });
  it('sorts blocks and finds a card', () => {
    expect(sortedBlocks([{ title: 'Zoo' }, { title: 'Ärger' }, { title: 'Bar' }]).map((x) => x.title)).toEqual(['Ärger', 'Bar', 'Zoo']);
    expect(isBlocked({ kind: 'movie', tmdbId: 1 }, [{ kind: 'tv', tmdbId: 1 }, { kind: 'movie', tmdbId: 1 }])).toBe(true);
    expect(isBlocked({ kind: 'movie', tmdbId: 2 }, [{ kind: 'movie', tmdbId: 1 }])).toBe(false);
  });
});

describe('ask errors by code', () => {
  it('a plain rate limit is not the quota text', () => {
    const plain = askError({ kind: 'server', code: 'rate_limited', retryAfter: 30 });
    expect(plain).toBe(t('Zu viele Versuche. Warte kurz und versuch es noch mal.'));
    expect(plain).not.toContain(t('Dein Limit für Anfragen ist erreicht.'));
    expect(askError({ kind: 'server', code: 'request_quota_exceeded', retryAfter: 30 })).toContain(t('Dein Limit für Anfragen ist erreicht.'));
  });
});

describe('cleanup', () => {
  it('sends no seasons when the whole show goes', () => {
    expect(removeSeasons([1, 2, 3], [])).toBeUndefined();
    expect(removeSeasons([1, 2, 3], [1, 2, 3])).toBeUndefined();
    expect(removeSeasons([1, 2, 3], [3, 1])).toEqual([1, 3]);
    expect(removeSeasons([1, 2], [9])).toBeUndefined();
  });
  it('says whether files went too', () => {
    expect(deletedText({ requestRemoved: true })).toBe(t('Anfrage gelöscht'));
    expect(deletedText({ requestRemoved: true, deleted: true })).toBe(t('Anfrage und Dateien gelöscht'));
    expect(deletedText({ requestRemoved: true, deleted: false })).toBe(t('Anfrage gelöscht, die Dateien bleiben liegen'));
    expect(deletedText({ requestRemoved: false, deleted: true })).toBe(t('Staffel gelöscht'));
    expect(deletedText({ requestRemoved: false, deleted: false })).toBe(t('Staffel nicht mehr angefragt, die Dateien bleiben liegen'));
  });
});

import { foundNothing, markOf, sendNote } from './requests';
describe('markOf', () => {
  it('an approved request nobody took yet waits, it is not being searched', () => {
    const note = 'Radarr ist gerade nicht erreichbar. Es wird später noch mal versucht.';
    expect(markOf({ state: 'approved', error: note })).toEqual({ text: t('wartet'), tone: 'wait' });
    expect(markOf({ state: 'approved', error: null })).toEqual({ text: t('wird gesucht'), tone: 'run' });
    expect(markOf({ state: 'processing', error: null })).toEqual({ text: t('wird gesucht'), tone: 'run' });
  });
});
describe('a search that found nothing', () => {
  const error = 'Die Suche hat nichts Passendes gefunden.'; // the words of the server (engine-requests, `stuck.rs`)
  it('is said, and only while the request is still open', () => {
    expect(foundNothing({ state: 'processing', error })).toBe(true);
    expect(foundNothing({ state: 'processing', error: null })).toBe(false);
    expect(foundNothing({ state: 'processing', error: 'Der Download hakt.' })).toBe(false);
    expect(foundNothing({ state: 'approved', error })).toBe(false);
    expect(foundNothing(null)).toBe(false);
    expect(markOf({ state: 'processing', error })).toEqual({ text: 'nothing found', tone: 'wait' });
    expect(sendNote(error)).toBe('The search found nothing that fits.');
  });
  it('comes with the reason of Radarr when there is one', () => {
    const refused = `${error} Radarr sagt: Release is blocklisted`;
    expect(foundNothing({ state: 'processing', error: refused })).toBe(true);
    expect(sendNote(refused)).toBe('The search found nothing that fits. Radarr says: Release is blocklisted');
    expect(sendNote(`${error} Bei der Suche von Hand zeigt Radarr aber etwas an.`)).toBe('The search found nothing that fits. A manual search in Radarr does show something.');
  });
});
describe('sendNote', () => {
  it('knows the sentences the server fills in', () => {
    const later = 'Es wird später noch mal versucht.';
    expect(sendNote(` Radarr 4K ist gerade nicht erreichbar. ${later} `)).toBe('Radarr 4K cannot be reached right now. It will be tried again later.');
    expect(sendNote(`Radarr ist nicht erreichbar. ${later} (timed out)`)).toBe('Radarr cannot be reached right now. It will be tried again later. (timed out)');
    expect(sendNote(`Radarr antwortet mit Fehler 503. ${later} (busy)`)).toBe('Radarr answers with error 503. It will be tried again later. (busy)');
    expect(sendNote('Sonarr hat die Anfrage abgelehnt (Fehler 400): Path is bad')).toBe('Sonarr refused the request (error 400): Path is bad');
    // What becomes of a download (engine-requests, `stuck.rs`), with the words of Radarr or Sonarr behind it.
    expect(sendNote('Der Download hakt: Aborted, cannot be completed')).toBe('The download is stuck: Aborted, cannot be completed');
    expect(sendNote('Der Download hakt.')).toBe('The download is stuck.');
    expect(sendNote('Der Download ist fehlgeschlagen: Aborted')).toBe('The download failed: Aborted');
    expect(sendNote('Der Download ist fehlgeschlagen.')).toBe('The download failed.');
    expect(sendNote('Kein Download gefunden.')).toBe('No download was found.');
    expect(sendNote('Radarr oder Sonarr kennt diesen Titel nicht mehr.')).toBe('Radarr or Sonarr no longer knows this title.');
    expect(sendNote('something else')).toBe('something else');
    expect(sendNote(undefined)).toBe('');
  });
});

import { canWithdraw } from './requests';
describe('canWithdraw', () => {
  it('only waiting or declined requests', () => {
    expect(canWithdraw({ state: 'pending' })).toBe(true);
    expect(canWithdraw({ state: 'declined' })).toBe(true);
    expect(canWithdraw({ state: 'processing' })).toBe(false);
    expect(canWithdraw({ state: 'available' })).toBe(false);
  });
});

describe('Merken for films and series', () => {
  it('only a title outside the library that nobody asked for', () => {
    expect(canKeep({ inLibrary: false, request: null })).toBe(true);
    expect(canKeep({ inLibrary: true, request: null })).toBe(false);
    expect(canKeep({ inLibrary: false, request: { id: 'r1', state: 'pending' } })).toBe(false);
  });
  it('the engine flag shows after a reload, a tap in the view wins over it', () => {
    const c = { kind: 'movie' as const, tmdbId: 603, onWatchlist: true };
    expect(isKept(c, {})).toBe(true);
    expect(isKept({ ...c, onWatchlist: false }, {})).toBe(false);
    expect(isKept({ ...c, onWatchlist: undefined }, {})).toBe(false);
    expect(isKept(c, { movie603: null })).toBe(false);
    expect(isKept({ ...c, onWatchlist: false }, { movie603: 'saved' })).toBe(true);
  });
  it('an "off" answer is plain saved, the rest stays as the server said', () => {
    expect(keepNote('off')).toBe('saved');
    expect(keepNote('requested')).toBe('requested');
    expect(keepNote('limit')).toBe('limit');
  });
  it('every outcome has its own line', () => {
    const lines = (['saved', 'requested', 'blocked', 'limit', 'busy', 'failed'] as const).map(keptText);
    expect(new Set(lines).size).toBe(6);
    expect(keptText('requested')).toContain('requested');
  });
});

describe('the page of a title that is not on the server', () => {
  const row = (id: string, state: RequestRow['state'], createdAt: number): RequestRow => ({ id, state, createdAt, kind: 'tv', tmdbId: 6, title: 'Nordlichter', seasons: [] }) as unknown as RequestRow;
  const detail = (status: string[], have: number[] = []): DiscoverDetail =>
    ({
      card: { kind: 'tv', tmdbId: 6, title: 'Nordlichter' }, inLibrary: have.length > 0,
      seasons: status.map((_, i) => ({ number: i, episodes: 3 })), seasonsHave: have.map((episodes, season) => ({ season, episodes })),
      seasonStatus: status.map((s, season) => ({ season, status: s })), options: { specials: true, partialSeasons: true }
    }) as unknown as DiscoverDetail;

  it('shows the request the link names, then the waiting one, then the newest alive', () => {
    const all = [row('a', 'declined', 9), row('b', 'approved', 3), row('c', 'pending', 1), row('d', 'processing', 5)];
    const c = { kind: 'tv' as const, tmdbId: 6 };
    expect(pickRequest(all, c, 'a')?.id).toBe('a');
    expect(pickRequest(all, c)?.id).toBe('c');
    expect(pickRequest(all.filter((r) => r.id !== 'c'), c)?.id).toBe('d');
    expect(pickRequest([all[0]], c)?.id).toBe('a');
    expect(pickRequest(all, { kind: 'movie', tmdbId: 6 })).toBeNull();
  });
  it('offers only seasons nobody has and nobody asked for, the first one ticked, never the specials', () => {
    const l = seasonPicks(detail(['none', 'available', 'pending', 'partial', 'none'], [0, 3, 0, 1, 0]));
    expect(l.map((s) => s.mark)).toEqual(['', 'have', 'asked', 'part', '']);
    expect(firstOpen(l)).toEqual([3]);
    expect(firstOpen(seasonPicks(detail(['none', 'available'], [0, 3])))).toEqual([]);
  });
  it('lists the specials the server names beside the seasons', () => {
    const d = detail(['none', 'none']);
    d.seasons = d.seasons.filter((s) => s.number > 0);
    d.seasonStatus![0].episodes = 5;
    expect(seasonPicks(d).map((s) => [s.number, s.episodes])).toEqual([[1, 3], [0, 5]]);
    expect(firstOpen(seasonPicks(d))).toEqual([1]);
    expect(seasonPicks({ ...d, options: { specials: false, partialSeasons: true } }).map((s) => s.number)).toEqual([1]);
  });
  it('does not offer a season that is partly here and already asked for', () => {
    const d = detail(['none', 'partial'], [0, 1]);
    d.seasonStatus![1].asked = true;
    expect(seasonPicks(d)[1].mark).toBe('asked');
  });
  it('lets go of an old request whose title left the server', () => {
    const old = row('a', 'available', 1);
    expect(isPast(old, { inLibrary: false, request: null })).toBe(true);
    expect(isPast(old, { inLibrary: true, request: null })).toBe(false);
    expect(isPast(old, { inLibrary: false, request: { state: 'available' } })).toBe(false);
    expect(isPast(row('b', 'pending', 1), { inLibrary: false, request: null })).toBe(false);
  });
  it('lets go of an old request whose title is only here in 4K now', () => {
    expect(isPast(row('a', 'available', 1), { inLibrary: true, only4k: true, request: null })).toBe(true);
  });
  it('is all there without its specials', () => {
    expect(allThere(detail(['none', 'available'], [0, 3]))).toBe(true);
    expect(allThere(detail(['none', 'available', 'none'], [0, 3, 0]))).toBe(false);
  });
  it('is not all there while a film is only here in 4K', () => {
    const d = detail([]);
    d.card = { ...d.card, kind: 'movie' };
    d.inLibrary = true;
    expect(allThere(d)).toBe(true);
    expect(allThere({ ...d, only4k: true })).toBe(false);
  });
  it('names what the button asks for', () => {
    expect([[], [0], [2], [1, 2, 3]].map(askWord)).toEqual(['Request', 'Request specials', 'Request season 2', 'Request 3 seasons']);
    expect(flipIn([1, 3], 2)).toEqual([1, 2, 3]);
    expect(flipIn([1, 3], 3)).toEqual([1]);
  });
});
