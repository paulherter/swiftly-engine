import { describe, expect, it } from 'vitest';
import type { ScrobbleLink } from './api/scrobbling';
import { cleanToken, linkState, visibleLinks } from './scrobbling';

const link = (o: Partial<ScrobbleLink> = {}): ScrobbleLink => ({ service: 'listenbrainz', available: true, linked: false, enabled: true, username: null, lastOkAt: null, lastError: null, pending: 0, ...o });

describe('scrobbling state', () => {
  it('tells unlinked, active, paused and refused apart', () => {
    expect(linkState(link())).toBe('unlinked');
    expect(linkState(link({ linked: true }))).toBe('active');
    expect(linkState(link({ linked: true, enabled: false }))).toBe('paused');
    expect(linkState(link({ linked: false, lastError: 'token refused' }))).toBe('error');
    expect(linkState(link({ linked: true, enabled: false, lastError: 'token refused' }))).toBe('error');
    expect(linkState(link({ linked: true, lastError: 'timeout, retrying' }))).toBe('active');
  });
  it('hides Last.fm without a key, never ListenBrainz', () => {
    const all = [link({ available: false }), link({ service: 'lastfm', available: false })];
    expect(visibleLinks(all).map((l) => l.service)).toEqual(['listenbrainz']);
    expect(visibleLinks(all, true).map((l) => l.service)).toEqual(['listenbrainz', 'lastfm']);
    expect(visibleLinks([link({ service: 'lastfm' })]).map((l) => l.service)).toEqual(['lastfm']);
  });
  it('cleans a pasted token', () => {
    expect(cleanToken(' ab12 \n cd34\n')).toBe('ab12cd34');
    expect(cleanToken('  \n')).toBeNull();
  });
});
