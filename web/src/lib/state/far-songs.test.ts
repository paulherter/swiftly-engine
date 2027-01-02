import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { OutRow, OutSong } from '../api/music';
import { askFar, type Far } from './far-songs';

const row = (o: Partial<OutRow<OutSong>>, ...titles: string[]): OutRow<OutSong> => ({ available: true, ...o, items: titles.map((title) => ({ mbid: title, title, artists: [] })) });
const run = async (answers: (OutRow<OutSong> | Error)[]) => {
  const seen: string[] = [];
  const asked: boolean[] = [];
  const over = askFar(async (parts) => {
    asked.push(parts);
    const a = answers.length > 1 ? answers.shift()! : answers[0];
    if (a instanceof Error) throw a;
    return a;
  }, new AbortController().signal, (f: Far) => seen.push(`${f.is}:${f.songs.map((s) => s.title).join()}`));
  await vi.runAllTimersAsync();
  await over;
  return { seen, asked };
};
beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

it('the first songs stand at once and the whole answer follows', async () => {
  expect(await run([row({ partial: true, retryAfterSecs: 2 }, 'A'), row({}, 'A', 'B')])).toEqual({ seen: ['there:A', 'there:A,B'], asked: [true, false] });
});
it('a busy source is asked again and is never taken for nothing', async () => {
  const { seen } = await run([row({ retryAfterSecs: 1 }), new Error('503'), row({}, 'A')]);
  expect(seen).toEqual(['coming:', 'down:', 'there:A']);
  const gone = await run([row({ away: true })]);
  expect(gone.seen.at(-1)).toBe('down:');
  expect(gone.seen).not.toContain('there:');
});
it('nothing is nothing only when the source says so', async () => {
  expect((await run([row({})])).seen).toEqual(['there:']);
});
