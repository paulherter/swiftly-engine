import { expect, it, vi } from 'vitest';

vi.mock('../api/client', () => ({ v1: {}, ApiError: class extends Error {} }));
import { Pager } from './pager.svelte';

it('a row that slipped onto the next page stands in the list once', async () => {
  const pages: Record<string, { items: { id: string }[]; nextCursor?: string }> = {
    '': { items: [{ id: 'a' }, { id: 'b' }], nextCursor: 'o2' },
    o2: { items: [{ id: 'b' }, { id: 'c' }] }
  };
  const list = new Pager(async (cursor = '') => ({ total: 3, sort: '', sorts: [], ...pages[cursor] }));
  await list.load();
  await list.loadMore();
  expect(list.items.map((x) => x.id)).toEqual(['a', 'b', 'c']);
  expect(list.more).toBe(false);
});

it('a list opened again stands there as far as it was read, and is renewed behind it', async () => {
  const all = Array.from({ length: 9 }, (_, i) => ({ id: `s${i}` }));
  let hold: Promise<void> | undefined;
  const get = async (cursor = '0') => {
    await hold;
    const at = Number(cursor);
    return { total: all.length, sort: 'alpha', sorts: [{ id: 'alpha', label: 'Name' }], items: all.slice(at, at + 3), ...(at + 3 < all.length && { nextCursor: String(at + 3) }) };
  };
  const first = new Pager(get, 'test');
  await first.load();
  await first.loadMore();
  all.splice(1, 1);
  let go = () => {};
  hold = new Promise((ok) => (go = ok));
  const again = new Pager(get, 'test');
  const done = again.load();
  expect(again.view.kind, 'no grey shapes').toBe('ready');
  expect(again.items).toHaveLength(6);
  expect(again.sort).toBe('alpha');
  // Scrolled on before the answer: it goes on from the renewed list.
  const more = again.loadMore();
  go();
  await Promise.all([done, more]);
  expect(again.items.map((x) => x.id)).toEqual(['s0', 's2', 's3', 's4', 's5', 's6', 's7', 's8']);
  const other = new Pager(get, 'other');
  void other.load();
  expect(other.view.kind, 'another list is not this one').toBe('loading');
});

it('a list that became empty shows nothing of before', async () => {
  let items = [{ id: 'a' }];
  const get = async () => ({ total: items.length, sort: '', sorts: [], items });
  await new Pager(get, 'liked').load();
  items = [];
  const list = new Pager(get, 'liked');
  await list.load();
  expect([list.view.kind, list.items.length, list.total]).toEqual(['empty', 0, 0]);
});

it('one gone and one come further down: the list opened again shows it by itself, and else stays untouched', async () => {
  const all = Array.from({ length: 9 }, (_, i) => ({ id: `s${i}` }));
  const get = async (cursor = '0') => {
    const at = Number(cursor);
    return { total: all.length, sort: '', sorts: [], items: all.slice(at, at + 3), ...(at + 3 < all.length && { nextCursor: String(at + 3) }) };
  };
  const turn = () => new Promise((ok) => setTimeout(ok));
  const first = new Pager(get, 'rest');
  await first.load();
  await first.loadMore();
  const same = new Pager(get, 'rest');
  await same.load();
  const stood = same.items;
  await turn();
  expect(same.items).toBe(stood);
  all[4] = { id: 'other' };
  const again = new Pager(get, 'rest');
  await again.load();
  await turn();
  expect(again.items.map((x) => x.id)).toEqual(['s0', 's1', 's2', 's3', 'other', 's5']);
  await again.loadMore();
  expect(again.items).toHaveLength(9);
});
