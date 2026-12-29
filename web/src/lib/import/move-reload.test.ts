import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { ImportReport } from '../api/import';

// What the server says to a look after the move is through: it has nothing left to do, and names nobody.
const through = { dry_run: true, users: { in_jellyfin: 3, created: 0, existing: 3, reset_required: 0 }, data: { created: 0, played: 5 }, unmatched: [] } as unknown as ImportReport;
const move = vi.fn(async () => through);
const waiting = vi.fn(async () => false);
vi.mock('../api/client', () => ({ v1: { move, moveLibraries: async () => ({ libraries: [] }), librariesWaiting: waiting } }));
const users = vi.fn(async (): Promise<unknown[]> => [{ name: 'alice' }, { name: 'kid', passwordMissing: true }, { name: 'old', passwordMissing: true }]);
vi.mock('../api/admin', () => ({ admin: { users } }));

const kept = { phase: 'run', url: '', file: '/import/jellyfin.db', images: '', saved: false, without: [], maps: [] };
beforeEach(() => vi.stubGlobal('sessionStorage', { getItem: () => JSON.stringify(kept), setItem: () => undefined, removeItem: () => undefined }));
afterEach(() => vi.unstubAllGlobals());

it('still names who needs a password when the page was loaded again during the move', async () => {
  const { Move } = await import('./move.svelte');
  const m = new Move('jellyfin');
  await vi.waitFor(() => expect(m.phase).toBe('done'));
  expect(m.report?.users.reset_required).toBe(2);
  expect(m.report?.users.reset_names).toEqual(['kid', 'old']);
});

it('shows the report without the names when the people do not answer', async () => {
  users.mockRejectedValueOnce(new Error('offline'));
  const { Move } = await import('./move.svelte');
  const m = new Move('jellyfin');
  await vi.waitFor(() => expect(m.phase).toBe('done'));
  expect(m.report?.users.reset_required).toBe(0);
});

it('names in the preview who gets another name here', async () => {
  vi.stubGlobal('sessionStorage', { getItem: () => null, setItem: () => undefined, removeItem: () => undefined });
  const renamed = [{ from: 'sam', to: 'sam (2)' }];
  move.mockResolvedValueOnce({ ...through, users: { ...through.users, renamed } } as unknown as ImportReport);
  const { Move } = await import('./move.svelte');
  const m = new Move('jellyfin');
  m.file = '/import/jellyfin.db';
  await m.search();
  expect(m.phase).toBe('found');
  await vi.waitFor(() => expect((m as unknown as { renamed: unknown }).renamed).toEqual(renamed));
});

it('waits and asks again when the server started to read once more just before the people moved', async () => {
  vi.stubGlobal('sessionStorage', { getItem: () => null, setItem: () => undefined, removeItem: () => undefined });
  const { ApiError } = await import('../api/core');
  const { Move } = await import('./move.svelte');
  const m = new Move('jellyfin');
  m.file = '/import/jellyfin.db';
  await m.search();
  await vi.waitFor(() => expect(m.people).toBeTruthy());
  vi.useFakeTimers();
  m.plan = null;
  move.mockClear();
  move.mockRejectedValueOnce(new ApiError('server', 'Zu viele Versuche.', 'rate_limited', 5, 429));
  const run = m.take();
  await vi.advanceTimersByTimeAsync(10_000);
  await run;
  vi.useRealTimers();
  expect(m.message).toBe('');
  expect(m.phase).toBe('done');
  expect(move).toHaveBeenCalledTimes(2);
});
