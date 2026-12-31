import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { DiscoverItem } from '../api/types';

const engine = vi.hoisted(() => ({ rows: {} as Record<string, unknown[][]>, down: new Set<string>(), asked: [] as string[] }));
vi.mock('../api/client', () => ({
  v1: {
    discoverServices: async () => [],
    discoverRow: async (id: string, q: { page?: number }) => {
      const page = q.page ?? 1;
      engine.asked.push(`${id} ${page}`);
      if (engine.down.has(`${id} ${page}`)) throw new Error('down');
      const all = engine.rows[id] ?? [[]];
      return { id, items: all[page - 1] ?? [], nextPage: page < all.length ? page + 1 : undefined, edition: 1 };
    }
  }
}));
const { Found } = await import('./found.svelte');
const { forget } = await import('./load');

const film = (tmdbId: number, more: Partial<DiscoverItem> = {}): DiscoverItem => ({ kind: 'movie', tmdbId, title: `Film ${tmdbId}`, status: 'none', ...more });
const ids = (f: InstanceType<typeof Found>) => f.list('popular-movie')?.items.map((c) => c.tmdbId);
const card = (f: InstanceType<typeof Found>, id: number) => f.list('popular-movie')!.items.find((c) => c.tmdbId === id);
const asked = (row: string) => engine.asked.filter((a) => a.startsWith(row));

beforeEach(() => {
  vi.useFakeTimers();
  forget('requests:found');
  engine.rows = { 'popular-movie': [[film(1), film(2)], [film(3, { status: 'requested', requestId: 'r3' }), film(4, { status: 'available' })], [film(5)]] };
  engine.down.clear();
  engine.asked.length = 0;
});
afterEach(() => void vi.useRealTimers());

test('coming back reads every page anew that was turned to: marks change, blocked titles go', async () => {
  const first = new Found();
  await first.load(true);
  await first.more('popular-movie');
  expect(ids(first)).toEqual([1, 2, 3, 4]);
  // Taken back on the page of the title, deleted, and one blocked meanwhile.
  engine.rows['popular-movie'] = [[film(1)], [film(3), film(4)], [film(5)]];
  const again = new Found();
  expect(ids(again), 'what was there stands at once').toEqual([1, 2, 3, 4]);
  await again.load(true);
  expect(ids(again)).toEqual([1, 3, 4]);
  expect(card(again, 3)?.request).toBeNull();
  expect(card(again, 4)?.inLibrary).toBe(false);
  await again.more('popular-movie');
  expect(ids(again)).toEqual([1, 3, 4, 5]);
});

test('a page without titles is not the end: it reads on, up to a bound', async () => {
  engine.rows['popular-movie'] = [[], [], [film(7)], [film(7)], [], [film(8)]];
  const f = new Found();
  await f.load(true);
  expect(ids(f)).toEqual([7]);
  await f.more('popular-movie');
  expect(ids(f)).toEqual([7, 8]);

  forget('requests:found');
  engine.rows['popular-movie'] = Array.from({ length: 50 }, () => []);
  engine.asked.length = 0;
  const none = new Found();
  await none.load(true);
  expect(ids(none)).toEqual([]);
  expect(asked('popular-movie').length).toBeLessThanOrEqual(5);
});

test('a page that did not come is asked for again by itself, and only its own row waits', async () => {
  engine.rows['popular-tv'] = [[film(1, { kind: 'tv' })], [film(2, { kind: 'tv' })]];
  const f = new Found();
  await f.load(true);
  engine.down.add('popular-movie 2');
  await f.more('popular-movie');
  expect(ids(f)).toEqual([1, 2]);
  await f.more('popular-tv');
  expect(f.list('popular-tv')?.items.length, 'the other row goes on').toBe(2);
  // Scrolling meanwhile does not ask again and again.
  await f.more('popular-movie');
  expect(asked('popular-movie 2')).toHaveLength(1);
  engine.down.clear();
  await vi.advanceTimersByTimeAsync(5000);
  expect(ids(f)).toEqual([1, 2, 3, 4]);
});

test('scrolled to the end while the row is read anew: it goes on afterwards', async () => {
  const f = new Found();
  await f.load(true);
  const anew = f.load(true);
  await f.more('popular-movie');
  await anew;
  await vi.advanceTimersByTimeAsync(0);
  expect(ids(f)).toEqual([1, 2, 3, 4]);
});

test('a second look right after the first does not say for a moment that nothing answers', async () => {
  const f = new Found();
  const [one, two] = [f.load(true), f.load(true)];
  await one;
  expect(f.dry).toBe(false);
  await two;
  expect(f.ready).toBe(true);
  expect(ids(f)).toEqual([1, 2]);
});

test('after the page is left nothing is tried again', async () => {
  const f = new Found();
  await f.load(true);
  engine.down.add('popular-movie 2');
  await f.more('popular-movie');
  f.stop();
  await vi.advanceTimersByTimeAsync(600_000);
  expect(asked('popular-movie 2')).toHaveLength(1);
});
