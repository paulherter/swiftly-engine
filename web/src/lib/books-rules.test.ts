import { describe, expect, it } from 'vitest';
import { normCard, normProgress, type BookCard } from './api/books';
import { chapterIndexAt, chaptersOf, cleanRate, groupBooks, isFinished, locate, nextChapterStart, nextRate, overallOf, partTracks, percent, previousChapterStart, resumeFrom, saveDue, seriesLine, skipBy, totalMs } from './books-rules';

const card = (o: Partial<BookCard> & { title: string }): BookCard => ({ id: o.title, kind: 'book', ...o });
const parts = [
  { id: 'p0', index: 0, durationMs: 60_000 },
  { id: 'p1', index: 1, durationMs: 90_000 },
  { id: 'p2', index: 2, durationMs: 30_000 }
];

describe('grouping', () => {
  const cards = [
    card({ title: 'Zeta', author: 'Anna Alt' }),
    card({ title: 'Band 10', author: 'Bea Bau', series: 'Saga', seriesIndex: 10 }),
    card({ title: 'Band 2', author: 'Bea Bau', series: 'Saga', seriesIndex: 2 }),
    card({ title: 'Einzeln', author: '  bea   bau ' }),
    card({ title: 'Ohne' }),
    card({ title: 'Solo', series: 'Saga', seriesIndex: 1 })
  ];
  it('by author: the same person once (spaces and case), unknown last, series order inside', () => {
    const g = groupBooks(cards, 'author');
    expect(g.map((x) => x.title)).toEqual(['Anna Alt', 'Bea Bau', '']);
    expect(g[2].unknown).toBe(true);
    expect(g[1].cards.map((c) => c.title)).toEqual(['Einzeln', 'Band 2', 'Band 10']);
  });
  it('by series: reading order by number (10 after 2), books without series last', () => {
    const g = groupBooks(cards, 'series');
    expect(g.map((x) => x.unknown)).toEqual([false, true]);
    expect(g[0].cards.map((c) => c.title)).toEqual(['Solo', 'Band 2', 'Band 10']);
    expect(g[1].cards).toHaveLength(3);
  });
  it('an empty library has no groups', () => expect(groupBooks([], 'author')).toEqual([]));
  it('names the volume of a series', () => {
    expect(seriesLine({ series: 'Saga', seriesIndex: 2.5 })).toMatch(/Saga, (Band|volume) 2,5/);
    expect(seriesLine({ series: 'Saga' })).toBe('Saga');
    expect(seriesLine({})).toBe('');
  });
});

describe('places over the parts', () => {
  it('sums the parts', () => expect(totalMs(parts)).toBe(180_000));
  it('finds the part and the place inside it', () => {
    expect(locate(parts, 0)).toEqual({ part: 0, offsetMs: 0 });
    expect(locate(parts, 59_999)).toEqual({ part: 0, offsetMs: 59_999 });
    expect(locate(parts, 60_000)).toEqual({ part: 1, offsetMs: 0 });
    expect(locate(parts, 150_000)).toEqual({ part: 2, offsetMs: 0 });
  });
  it('clamps before the start and past the end', () => {
    expect(locate(parts, -5)).toEqual({ part: 0, offsetMs: 0 });
    expect(locate(parts, 999_999)).toEqual({ part: 2, offsetMs: 30_000 });
    expect(locate([], 5)).toEqual({ part: 0, offsetMs: 0 });
  });
  it('overallOf is the inverse of locate', () => {
    for (const ms of [0, 1, 59_999, 60_000, 123_456, 180_000]) {
      const a = locate(parts, ms);
      expect(overallOf(parts, a.part, a.offsetMs)).toBe(ms);
    }
  });
});

describe('chapters', () => {
  const ch = [
    { title: 'Eins', startMs: 0 },
    { title: 'Zwei', startMs: 100_000 },
    { title: 'Drei', startMs: 250_000 }
  ];
  it('finds the chapter of a place', () => {
    expect(chapterIndexAt(ch, 0)).toBe(0);
    expect(chapterIndexAt(ch, 99_999)).toBe(0);
    expect(chapterIndexAt(ch, 100_000)).toBe(1);
    expect(chapterIndexAt(ch, 9e9)).toBe(2);
    expect(chapterIndexAt([], 5)).toBe(-1);
    expect(chapterIndexAt([{ title: 'x', startMs: 500 }], 100)).toBe(-1);
  });
  it('a book without chapters gets one per part; one part gets none', () => {
    const c = chaptersOf({ chapters: [], parts });
    expect(c.map((x) => x.startMs)).toEqual([0, 60_000, 150_000]);
    expect(chaptersOf({ chapters: [], parts: [parts[0]] })).toEqual([]);
  });
  it('sorts chapters that arrive out of order', () => expect(chaptersOf({ chapters: [ch[2], ch[0], ch[1]], parts }).map((x) => x.title)).toEqual(['Eins', 'Zwei', 'Drei']));
  it('previous: restarts the chapter after 3 s, else goes one back; next: the start of the following one', () => {
    expect(previousChapterStart(ch, 105_000)).toBe(100_000);
    expect(previousChapterStart(ch, 101_000)).toBe(0);
    expect(previousChapterStart(ch, 1000)).toBe(0);
    expect(previousChapterStart([], 1000)).toBe(0);
    expect(nextChapterStart(ch, 10)).toBe(100_000);
    expect(nextChapterStart(ch, 260_000)).toBeUndefined();
  });
});

describe('skip and speed', () => {
  it('skips 30 s and stays inside the book', () => {
    expect(skipBy(100_000, 30_000, 500_000)).toBe(130_000);
    expect(skipBy(10_000, -30_000, 500_000)).toBe(0);
    expect(skipBy(490_000, 30_000, 500_000)).toBe(500_000);
  });
  it('speed goes round the list and survives junk', () => {
    expect(nextRate(1)).toBe(1.25);
    expect(nextRate(2)).toBe(0.75);
    expect(nextRate(7)).toBe(1.25); // junk counts as 1x
    expect(cleanRate('1.5')).toBe(1.5);
    expect(cleanRate(null)).toBe(1);
    expect(cleanRate('abc')).toBe(1);
  });
});

describe('progress', () => {
  const total = 3_600_000;
  it('saves at most every 3 s while playing, never the same place, always at pause', () => {
    const base = { now: 10_000, lastAt: 8_000, lastMs: 1000, ms: 3000 };
    expect(saveDue(base)).toBe(false); // 2 s ago
    expect(saveDue({ ...base, now: 11_000 })).toBe(true);
    expect(saveDue({ ...base, now: 11_000, ms: 1000 })).toBe(false); // same place
    expect(saveDue({ ...base, now: 11_000, ms: 1500 })).toBe(false); // moved less than 1 s
    expect(saveDue({ ...base, force: true })).toBe(true); // pause
    expect(saveDue({ ...base, force: true, ms: 1000 })).toBe(false);
    expect(saveDue({ now: 5, lastAt: 0, lastMs: -1, ms: 0, force: true })).toBe(true); // first save, even at 0
  });
  it('finished means the last 15 s', () => {
    expect(isFinished(total - 15_000, total)).toBe(true);
    expect(isFinished(total - 16_000, total)).toBe(false);
    expect(isFinished(5, 0)).toBe(false);
  });
  it('resumes a little before the saved place; a finished or unknown book starts at 0', () => {
    expect(resumeFrom({ fraction: 0.5, positionMs: 1_800_000, finished: false }, total)).toBe(1_797_000);
    expect(resumeFrom({ fraction: 0, positionMs: 1000, finished: false }, total)).toBe(0);
    expect(resumeFrom({ fraction: 1, positionMs: total, finished: true }, total)).toBe(0);
    expect(resumeFrom({ fraction: 0.999, positionMs: total - 5000, finished: false }, total)).toBe(0);
    expect(resumeFrom(undefined, total)).toBe(0);
    expect(resumeFrom({ fraction: 0.5, positionMs: 0, finished: false }, total)).toBe(1_797_000); // the list knew only a share
  });
  it('shows a share only while it is under way', () => {
    expect(percent({ fraction: 0.004, positionMs: 1, finished: false })).toBe(1);
    expect(percent({ fraction: 0.5, positionMs: 1, finished: false })).toBe(50);
    expect(percent({ fraction: 1, positionMs: 1, finished: true })).toBeNull();
    expect(percent(undefined)).toBeNull();
  });
  it('reads both answers of the list: a share or an object', () => {
    expect(normProgress({ percent: 25 }, 400_000)).toMatchObject({ fraction: 0.25 });
    expect(normProgress(0.25, 400_000)).toEqual({ fraction: 0.25, positionMs: 0, finished: false }); // a share only: the page works the place out from the length
    expect(normProgress(0)).toBeUndefined();
    expect(normProgress(null)).toBeUndefined();
    expect(normProgress({ positionMs: 30_000 }, 300_000)).toEqual({ fraction: 0.1, positionMs: 30_000, finished: false });
    expect(normProgress({ played: true })?.finished).toBe(true);
    expect(normCard({ id: 'a', title: 'T', kind: 'audiobook', userData: { positionMs: 5000, played: false }, cover: { tag: 'tag1' }, author: '', seriesNo: 2 })).toMatchObject({ kind: 'audiobook', author: undefined, cover: { tag: 'tag1' }, seriesIndex: 2, progress: { positionMs: 5000 } });
    expect(normCard({ id: 'b', title: 'E', kind: 'ebook' }).kind).toBe('book');
  });
});

describe('player rows', () => {
  it('one row per part, all of one album so they play without a gap', () => {
    const rows = partTracks({ id: 'b1', title: 'Das Buch', author: 'Anna', cover: { tag: 't' } }, parts);
    expect(rows.map((r) => r.id)).toEqual(['p0', 'p1', 'p2']);
    expect(new Set(rows.map((r) => r.album?.id))).toEqual(new Set(['b1']));
    expect(rows[0]).toMatchObject({ title: 'Das Buch', durationMs: 60_000, cover: { itemId: 'b1', tag: 't' }, artist: { name: 'Anna' } });
  });
});
