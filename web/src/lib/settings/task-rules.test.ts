import { expect, it, vi } from 'vitest';
import type { AdminTask } from '../api/admin';

vi.mock('../i18n', () => ({ lang: 'de', t: (s: string, v: Record<string, unknown> = {}) => s.replace(/\{(\w+)\}/g, (_, k: string) => String(v[k])) }));
const { failed, taskGroups, taskLine } = await import('./task-rules');

const task = (o: Partial<AdminTask>): AdminTask => ({ key: 'scan', name: 'x', description: '', category: '', categoryKey: 'library', trigger: 'interval', triggerText: '', state: 'idle', progress: null, last: null, nextRunAt: null, canRun: true, canCancel: false, ...o });
const last = (o = {}) => ({ startedAt: Date.now() - 2 * 3_600_000, durationMs: 41_000, ok: true, error: null, errorText: null, ...o });

it('says what a job does and did', () => {
  expect(taskLine(task({}))).toBe('Noch nie gelaufen');
  expect(taskLine(task({ last: last() }))).toBe('Vor 2 Std. · 41 Sek.');
  expect(taskLine(task({ last: last({ ok: false, errorText: 'Kein Platz' }) }))).toBe('Kein Platz · Vor 2 Std.');
  expect(taskLine(task({ state: 'running', progress: { done: 31, total: 100 }, last: last({ ok: false }) }))).toBe('Läuft gerade · 31 %');
  expect(failed(task({ state: 'running', last: last({ ok: false }) }))).toBe(false);
});
it('groups them, unknown kinds under maintenance, and hides the job of a hidden feature', () => {
  const l = [task({ key: 'a', categoryKey: undefined }), task({ key: 'optimize', categoryKey: 'media' }), task({})];
  expect(taskGroups(l, false).map(([g, x]) => [g, x.map((y) => y.key)])).toEqual([['Mediatheken', ['scan']], ['Wartung', ['a']]]);
  expect(taskGroups(l, true).map(([g]) => g)).toEqual(['Mediatheken', 'Medien', 'Wartung']);
});
