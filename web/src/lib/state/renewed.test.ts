import { expect, it } from 'vitest';
import { renewed, settled } from './renewed';

const list = (n: number, from = 0) => Array.from({ length: n }, (_, i) => ({ id: `t${i + from}` }));
/** A server with these rows, two of them to a page. */
const server = (rows: { id: string }[]) => {
  const asked: (string | undefined)[] = [];
  const get = async (cursor?: string) => {
    asked.push(cursor);
    const at = Number(cursor ?? 0);
    return { items: rows.slice(at, at + 2), total: rows.length, ...(at + 2 < rows.length && { nextCursor: String(at + 2) }) };
  };
  return { asked, get };
};

it('one request is enough when nothing came and nothing went', async () => {
  const s = server(list(9));
  const r = await renewed({ items: list(6), total: 9, next: '6' }, s.get);
  expect(s.asked).toEqual([undefined]);
  expect([r.items.length, r.total, r.next]).toEqual([6, 9, '6']);
});

it('a title that is gone, or no longer to be seen, leaves the list however far down it stood', async () => {
  const s = server(list(9).filter((x) => x.id !== 't4'));
  const r = await renewed({ items: list(6), total: 9, next: '6' }, s.get);
  expect(r.items.map((x) => x.id)).toEqual(['t0', 't1', 't2', 't3', 't5', 't6']);
  expect([r.total, r.next]).toEqual([8, '6']);
});

it('is read as far as it stood, and no further', async () => {
  const s = server([{ id: 'new' }, ...list(9)]);
  const r = await renewed({ items: list(4), total: 9, next: '4' }, s.get);
  expect(r.items.map((x) => x.id)).toEqual(['new', 't0', 't1', 't2']);
  expect(s.asked).toEqual([undefined, '2']);
});

it('ends with the list', async () => {
  const r = await renewed({ items: list(6), total: 9, next: '6' }, server(list(1)).get);
  expect([r.items.length, r.total, r.next]).toEqual([1, 1, undefined]);
});

it('the rest behind the same beginning is read when asked for, as far as it stood', async () => {
  const rows = list(9);
  rows[4] = { id: 'other' };
  const s = server(rows);
  const r = await renewed({ items: list(6), total: 9, next: '6' }, s.get);
  expect(r.items.map((x) => x.id), 'what stood stands at once').toEqual(['t0', 't1', 't2', 't3', 't4', 't5']);
  const fresh = await r.rest!();
  expect(s.asked).toEqual([undefined, '2', '4']);
  expect(settled(r, r.items, fresh)?.items.map((x) => x.id)).toEqual(['t0', 't1', 't2', 't3', 'other', 't5']);
  // Scrolled on meanwhile: what came stays below, and it goes on from there.
  const now = { items: list(8), total: 9, next: '8' };
  expect(settled(now, r.items, fresh)).toEqual({ items: [...fresh.items, { id: 't6' }, { id: 't7' }], total: 9, next: '8' });
});

it('nothing different, nothing to show; a list of one page has no rest', async () => {
  const s = server(list(9));
  const r = await renewed({ items: list(6), total: 9, next: '6' }, s.get);
  expect(settled(r, r.items, await r.rest!())).toBeUndefined();
  expect((await renewed({ items: list(2), total: 9, next: '2' }, s.get)).rest).toBeUndefined();
});
