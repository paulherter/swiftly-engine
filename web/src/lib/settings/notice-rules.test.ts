import { describe, expect, it } from 'vitest';
import { noticeGroups, prefOf, sayOf } from './notice-rules';

const events = (o: { admin: boolean; requests: boolean; music?: boolean }) => noticeGroups(o).flatMap((g) => g.rows.map((r) => r.event));

describe('notices of a person', () => {
  it('the four values and what they mean on the server', () => {
    for (const s of ['both', 'bell', 'alert', 'off'] as const) expect(sayOf(prefOf('new_episode', s))).toBe(s);
    expect(prefOf('new_episode', 'bell')).toEqual({ event: 'new_episode', inbox: true, alert: false });
  });
  it('an administrator sees all ten, a person seven, and none of music', () => {
    expect(events({ admin: true, requests: true })).toHaveLength(10);
    expect(events({ admin: false, requests: true })).toHaveLength(7);
    expect(events({ admin: true, requests: true }).some((e) => e.startsWith('music') || e === 'new_album')).toBe(false);
  });
  it('where music can be asked for its notices follow the rows of the films', () => {
    const also = (o: { admin: boolean; requests: boolean; music: boolean }) => noticeGroups(o).flatMap((g) => g.rows.map((r) => r.also)).filter(Boolean);
    expect(events({ admin: false, requests: false, music: true })).toEqual(['request_approved', 'request_available', 'request_declined', 'request_failed', 'new_episode']);
    expect(events({ admin: true, requests: false, music: true })).toContain('request_pending');
    expect(also({ admin: true, requests: true, music: true })).toEqual(['music_request_approved', 'music_request_available', 'music_request_declined', 'music_request_failed', 'music_request_pending']);
  });
  it('without requests on the server nothing about requests or problems', () => {
    expect(events({ admin: true, requests: false })).toEqual(['new_episode', 'update_available']);
  });
});
