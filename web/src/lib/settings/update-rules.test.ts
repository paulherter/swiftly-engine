import { describe, expect, it } from 'vitest';
import type { UpdateInfo } from '../api/admin';
import { askAgain, updateLine, watchers } from './update-rules';

const t = (key: string, args: Record<string, string | number> = {}) => key.replace(/\{(\w+)\}/g, (_, k: string) => String(args[k]));
const u = (more: Partial<UpdateInfo>): UpdateInfo => ({ available: true, state: 'outdated', current: '0.1.0', latest: '0.2.0', ...more });

describe('a new version', () => {
  it('says nothing when there is nothing to say', () => {
    expect(updateLine(u({}), t)).toEqual({ text: '', bad: false });
    expect(askAgain(u({}))).toBe(0);
  });
  it('shows how far it is, also when the size is not known', () => {
    expect(updateLine(u({ progress: { phase: 'downloading', done: 45, total: 99 } }), t).text).toBe('Lädt … 45 %');
    expect(updateLine(u({ progress: { phase: 'downloading', done: 0, total: 0 } }), t).text).toBe('Lädt … 0 %');
    expect(askAgain(u({ progress: { phase: 'saving', done: 0, total: 0 } }))).toBeLessThan(1000);
  });
  it('names who plays, once each, and says it when nobody can be named', () => {
    const two = [{ user: 'Mara', title: 'Metropolis' }, { user: 'Mara', title: 'Metropolis' }];
    expect(watchers(u({ watching: two, playing: true }), t)).toEqual(['Mara schaut „Metropolis“']);
    expect(watchers(u({ watching: [], playing: true }), t)).toEqual(['Gerade schaut jemand']);
    expect(watchers(u({}), t)).toEqual([]);
    expect(updateLine(u({ whenFree: true, watching: two }), t).text).toBe('Startet, sobald niemand mehr schaut · Mara schaut „Metropolis“');
  });
  it('says which version runs again after one that did not start', () => {
    expect(updateLine(u({ state: 'failed', reason: 'start_failed' }), t)).toEqual({ text: 'Hier nicht gestartet. Version 0.1.0 läuft wieder.', bad: true });
    expect(updateLine(u({ state: 'failed', reason: 'something new' }), t).text).toBe('Das Laden hat nicht geklappt');
  });
});
