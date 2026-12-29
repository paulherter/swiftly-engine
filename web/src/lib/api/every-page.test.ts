import { expect, it } from 'vitest';
import { everyPage } from './every-page';

it('reads a list to its end', async () => {
  const pages: Record<string, { items: number[]; nextCursor?: string }> = { first: { items: [1, 2], nextCursor: 'b' }, b: { items: [3], nextCursor: 'c' }, c: { items: [4] } };
  expect(await everyPage((cursor) => Promise.resolve(pages[cursor ?? 'first']))).toEqual([1, 2, 3, 4]);
});

it('stops at an empty page', async () => {
  expect(await everyPage(() => Promise.resolve({ items: [], nextCursor: 'again' }))).toEqual([]);
});
