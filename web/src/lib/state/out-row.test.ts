import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { OutRow } from '../api/music';
import { askRow, forgetRows, rowAhead } from './out-row';

const some = (n: number): OutRow<number> => ({ available: true, items: [n] });
const wait: OutRow<number> = { available: true, retryAfterSecs: 5, items: [] };
beforeEach(() => vi.useFakeTimers());
afterEach(() => (vi.useRealTimers(), forgetRows()));

it('asks again when the first answer is on its way', async () => {
  const answers = [wait, some(1)];
  const got: [number[], boolean][] = [];
  askRow('a', async () => answers.shift()!, (r, done) => got.push([r.items, done]));
  await vi.advanceTimersByTimeAsync(5100);
  expect(got).toEqual([[[], false], [[1], true]]);
});

it('gives up after a few times, and nothing is heard once the page is gone', async () => {
  const ask = vi.fn(async () => wait);
  let done = false;
  askRow('b', ask, (_, d) => (done = d));
  await vi.advanceTimersByTimeAsync(600_000);
  expect([ask.mock.calls.length, done]).toEqual([4, true]);
  const got = vi.fn();
  askRow('c', async () => some(1), got)();
  await vi.advanceTimersByTimeAsync(10);
  expect(got).not.toHaveBeenCalled();
});

it('shows what is known so far and asks on until the row is whole', async () => {
  const answers: OutRow<number>[] = [{ available: true, partial: true, retryAfterSecs: 2, items: [] }, { available: true, partial: true, retryAfterSecs: 2, items: [1] }, { available: true, items: [1, 2] }];
  const got: [number[], boolean][] = [];
  askRow('e', async () => answers.shift()!, (r, done) => got.push([r.items, done]));
  await vi.advanceTimersByTimeAsync(4100);
  expect(got).toEqual([[[], false], [[1], false], [[1, 2], true]]);
  // On the way back a shorter answer does not take away what stood there.
  const again: number[][] = [];
  askRow<number>('e', async () => ({ available: true, partial: true, items: [9] }), (r) => again.push(r.items));
  await vi.advanceTimersByTimeAsync(10);
  expect(again).toEqual([[1, 2]]);
});

it('waits for the whole row right after the part', async () => {
  const got: number[][] = [];
  askRow<number>('g', async () => ({ available: true, partial: true, retryAfterSecs: 2, items: [1] }), (r) => got.push(r.items), async () => some(2));
  await vi.advanceTimersByTimeAsync(10);
  expect(got).toEqual([[1], [2]]);
});

it('a row fetched ahead is not asked for twice', async () => {
  const ask = vi.fn(async () => some(1));
  rowAhead('f', ask);
  rowAhead('f', ask);
  const got: number[][] = [];
  askRow<number>('f', ask, (r) => got.push(r.items));
  await vi.advanceTimersByTimeAsync(10);
  expect([ask.mock.calls.length, got]).toEqual([1, [[1]]]);
});

it('shows the last answer at once and keeps it when nobody answers', async () => {
  askRow('d', async () => some(1), () => {});
  await vi.advanceTimersByTimeAsync(10);
  const got: number[][] = [];
  askRow<number>('d', () => Promise.reject(new Error('away')), (r) => got.push(r.items));
  expect(got).toEqual([[1]]);
  await vi.advanceTimersByTimeAsync(10);
  expect(got).toEqual([[1]]);
});

it('a row somebody waits for outlasts a source that is away for a moment', async () => {
  const gone: OutRow<number> = { available: true, away: true, items: [] };
  const answers = [gone, wait, gone, wait, gone, some(1)];
  const got: number[][] = [];
  askRow('h', async () => answers.shift()!, (r, done) => done && got.push(r.items), undefined, 8);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(got).toEqual([[1]]);
});
