import { describe, expect, it } from 'vitest';
import type { NoticePref } from '../api/notices';
import { noticeGroups, prefsFor, sayOf, says, type NoticeTopic } from './notice-rules';

const topics = (o: { admin: boolean; requests: boolean; music?: boolean }) => noticeGroups(o).flatMap((g) => g.rows);
const ids = (o: Parameters<typeof topics>[0]) => topics(o).map((r) => r.id);
const all = topics({ admin: true, requests: true, music: true });
const topic = (id: NoticeTopic['id']) => all.find((r) => r.id === id)!;
/** As the server answers for somebody who never changed anything (alert_by_default in engine-domain). */
const LOUD = ['request_available', 'music_request_available', 'request_pending', 'music_request_pending', 'issue_resolved', 'new_episode', 'delete_request_pending', 'delete_request_done', 'delete_request_declined'];
const fresh = (): NoticePref[] => all.flatMap((r) => [...r.loud, ...(r.quiet ?? [])]).map((event) => ({ event, inbox: true, alert: LOUD.includes(event) }));
const but = (event: string, change: Partial<NoticePref>) => fresh().map((p) => (p.event === event ? { ...p, ...change } : p));

describe('notices of a person', () => {
  it('six topics for an administrator, three for a person, fewer where nothing can be asked for', () => {
    expect(ids({ admin: true, requests: true })).toEqual(['mine', 'episodes', 'problems', 'asked', 'reported', 'version']);
    expect(ids({ admin: false, requests: true })).toEqual(['mine', 'episodes', 'problems']);
    expect(ids({ admin: true, requests: false })).toEqual(['episodes', 'version']);
    expect(ids({ admin: true, requests: false, music: true })).toEqual(['mine', 'episodes', 'asked', 'version']);
  });
  it('whoever never changed anything sees the standard, not a mixture', () => {
    expect(all.map((r) => [r.id, sayOf(r, fresh())])).toEqual([['mine', 'here'], ['episodes', 'on'], ['problems', 'on'], ['asked', 'on'], ['reported', 'bell'], ['version', 'bell']]);
  });
  it('a topic writes all its events, and reads back what was written', () => {
    for (const r of all)
      for (const [s] of says(r, 'on')) {
        if (s === 'own') continue;
        const sent = prefsFor(r, s, fresh());
        expect(sent).toHaveLength(r.loud.length + (r.quiet?.length ?? 0));
        expect(sayOf(r, sent), `${r.id} ${s}`).toBe(s);
      }
    expect(prefsFor(topic('mine'), 'here', but('x', {})).filter((p) => p.alert).map((p) => p.event)).toEqual(topic('mine').loud);
  });
  it('single events that were set before the topics stay as they are and stand there as "Eigene"', () => {
    for (const [id, event, change] of [['mine', 'request_declined', { inbox: false }], ['mine', 'music_request_failed', { alert: true }], ['problems', 'issue_resolved', { alert: false, inbox: false }], ['asked', 'delete_request_pending', { alert: false }], ['episodes', 'new_episode', { inbox: false }]] as const) {
      const prefs = but(event, change);
      expect(sayOf(topic(id), prefs), event).toBe('own');
      expect(says(topic(id), 'own')[0]![0]).toBe('own');
    }
    expect(says(topic('mine'), 'here').map(([s]) => s)).toEqual(['on', 'here', 'bell', 'off']);
  });
  it('an older server without some events: only what it knows is read and sent', () => {
    const old = fresh().filter((p) => !/^(music|delete)_/.test(p.event));
    expect(sayOf(topic('mine'), old)).toBe('here');
    expect(prefsFor(topic('mine'), 'off', old).map((p) => p.event).sort()).toEqual(['request_approved', 'request_available', 'request_declined', 'request_failed']);
    expect(sayOf(topic('version'), [])).toBeNull();
  });
});
