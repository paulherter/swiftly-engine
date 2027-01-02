import { describe, expect, it } from 'vitest';
import type { SlskdView, UsenetView } from '../api/admin';
import { inOrder, ownSpeed, ownTries, sameFormats, slskdBody, slskdTrouble, usenetBody, wantedLine } from './music-sources';

const slskd: SlskdView = { url: 'http://slskd:5030', apiKey: '****9f2a', downloadsDir: '/downloads', mode: 'primary', formats: ['mp3'], minSpeedKib: 250, enabled: true };
const usenet: UsenetView = { prowlarrUrl: 'http://p', prowlarrApiKey: '****1', sabUrl: 'http://s', sabApiKey: '****2', completeDir: '/d', category: 'songs', formats: ['flac', 'mp3'], afterTries: 7, enabled: true };

describe('Soulseek and Usenet', () => {
  it('keeps what a page does not show when another value is saved', () => {
    expect(slskdBody(slskd, { enabled: false })).toEqual({ url: 'http://slskd:5030', downloadsDir: '/downloads', mode: 'primary', formats: ['mp3'], minSpeedKib: 250, enabled: false });
    expect(usenetBody(usenet, { formats: ['flac'] })).toEqual({ prowlarrUrl: 'http://p', sabUrl: 'http://s', completeDir: '/d', category: 'songs', formats: ['flac'], afterTries: 7, enabled: true });
  });
  it('never sends the covered key back', () => {
    expect(JSON.stringify([slskdBody(slskd), usenetBody(usenet)])).not.toContain('****');
  });
  it('names only values that somebody set', () => {
    expect([ownSpeed(slskd), ownSpeed({ ...slskd, minSpeedKib: 0 }), ownSpeed(null)]).toEqual([250, null, null]);
    expect([ownTries(usenet), ownTries({ ...usenet, afterTries: 3 }), ownTries(null)]).toEqual([7, null, null]);
  });
  it('has the better format first, and one row while both take the same', () => {
    expect(inOrder(['mp3', 'flac'])).toEqual(['flac', 'mp3']);
    expect([sameFormats(['mp3', 'flac'], ['flac', 'mp3']), sameFormats(['mp3'], ['flac', 'mp3'])]).toEqual([true, false]);
  });
  it('says what is wrong with a slskd that answers', () => {
    const probe = (connected: boolean, loggedIn: boolean, downloadsDirOk = true) => ({ status: { version: '1', connected, loggedIn }, downloadsDirOk });
    expect(slskdTrouble(probe(true, true))).toBe('');
    expect(slskdTrouble(probe(true, true, false))).toContain('folder');
    expect(slskdTrouble(probe(true, false))).toContain('not signed in');
    expect(slskdTrouble(probe(false, false))).toContain('not connected');
  });
  it('says why an album is not there yet and when it is looked for again', () => {
    expect(wantedLine({ requestId: '1', title: 'A', stage: 'wanted', attempts: 3, nextAttemptAt: Date.now() + 2 * 3_600_000, reason: 'no_results', note: '' })).toBe('Soulseek found nothing · Try 3 · In 2 h');
  });
});
