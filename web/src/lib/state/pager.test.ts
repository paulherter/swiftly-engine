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
