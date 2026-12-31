import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { OutRow } from '../api/music';
import { askRow, forgetRows } from './out-row';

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

it('shows the last answer at once and keeps it when nobody answers', async () => {
  askRow('d', async () => some(1), () => {});
  await vi.advanceTimersByTimeAsync(10);
  const got: number[][] = [];
  askRow<number>('d', () => Promise.reject(new Error('away')), (r) => got.push(r.items));
  expect(got).toEqual([[1]]);
  await vi.advanceTimersByTimeAsync(10);
  expect(got).toEqual([[1]]);
});
