// Plain rules of the books page and the audiobook mode of the player (no DOM, no network): grouping, chapters, places, speed, saving.
import type { BookCard, BookChapter, BookDetail, BookPart, BookProgress } from './api/books';
import type { TrackRow } from './api/music';
import { t } from './i18n';

export type BookGroupBy = 'author' | 'series';
export interface BookGroup { key: string; title: string; /** no author / no series: the group says so and sorts last */ unknown: boolean; cards: BookCard[] }

const collator = new Intl.Collator('de', { sensitivity: 'base', numeric: true });
const norm = (s: string | undefined) => (s ?? '').trim().replace(/\s+/g, ' ');
const byTitle = (a: BookCard, b: BookCard) => collator.compare(a.title, b.title);
const bySeries = (a: BookCard, b: BookCard) => (a.seriesIndex ?? Infinity) - (b.seriesIndex ?? Infinity) || byTitle(a, b);

/** Groups by author (a person's books by series, then title) or by series (in reading order). Unknown groups sort last. */
export function groupBooks(cards: readonly BookCard[], by: BookGroupBy): BookGroup[] {
  const groups = new Map<string, BookGroup>();
  for (const c of cards) {
    const name = norm(by === 'author' ? c.author : c.series);
    const key = name ? name.toLocaleLowerCase('de') : '';
    let g = groups.get(key);
    if (!g) groups.set(key, (g = { key: key || '~unknown', title: name, unknown: !name, cards: [] }));
    g.cards.push(c);
  }
  const out = [...groups.values()];
  for (const g of out) g.cards.sort(by === 'series' ? bySeries : (a, b) => collator.compare(norm(a.series), norm(b.series)) || bySeries(a, b));
  return out.sort((a, b) => Number(a.unknown) - Number(b.unknown) || collator.compare(a.title, b.title));
}

/** "Band 2" / "Band 2,5" of a series. */
export const seriesLine = (c: Pick<BookCard, 'series' | 'seriesIndex'>): string =>
  !c.series ? '' : c.seriesIndex === undefined ? c.series : t('{series}, Band {n}', { series: c.series, n: String(c.seriesIndex).replace('.', ',') });

// ---- places in an audiobook: one position over the whole book, the parts only decide which file plays -------------------------

export const totalMs = (parts: readonly BookPart[]): number => parts.reduce((n, p) => n + Math.max(0, p.durationMs), 0);

/** The part a place of the whole book lies in, and the place inside that part. Past the end: the end of the last part. */
export function locate(parts: readonly BookPart[], overallMs: number): { part: number; offsetMs: number } {
  if (parts.length === 0) return { part: 0, offsetMs: 0 };
  let left = Math.max(0, overallMs);
  for (let i = 0; i < parts.length; i++) {
    if (left < parts[i].durationMs || i === parts.length - 1) return { part: i, offsetMs: Math.min(left, parts[i].durationMs) };
    left -= parts[i].durationMs;
  }
  return { part: parts.length - 1, offsetMs: 0 };
}

/** The place in the whole book of a place inside one part. */
export function overallOf(parts: readonly BookPart[], part: number, offsetMs: number): number {
  let n = 0;
  for (let i = 0; i < part && i < parts.length; i++) n += parts[i].durationMs;
  return n + Math.max(0, offsetMs);
}

/** The chapters of a book; a book without chapters gets one per part (what the engine says too, so a half-answer still works). */
export function chaptersOf(d: Pick<BookDetail, 'chapters' | 'parts'>): BookChapter[] {
  if (d.chapters.length > 0) return [...d.chapters].sort((a, b) => a.startMs - b.startMs);
  if (d.parts.length <= 1) return [];
  let at = 0;
  return d.parts.map((p, i) => {
    const c = { title: t('Teil {n}', { n: i + 1 }), startMs: at };
    at += p.durationMs;
    return c;
  });
}

/** Index of the chapter a place lies in (-1 before the first or without chapters). */
export function chapterIndexAt(chapters: readonly BookChapter[], ms: number): number {
  let lo = 0;
  let hi = chapters.length - 1;
  let found = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (chapters[mid].startMs <= ms) {
      found = mid;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  return found;
}

export const chapterEnd = (chapters: readonly BookChapter[], i: number, total: number): number => (i + 1 < chapters.length ? chapters[i + 1].startMs : total);

/** "Previous chapter" restarts the chapter when it has played longer than this (as the music player's previous does). */
export const CHAPTER_RESTART_MS = 3000;
export function previousChapterStart(chapters: readonly BookChapter[], ms: number): number {
  const i = chapterIndexAt(chapters, ms);
  if (i < 0) return 0;
  return ms - chapters[i].startMs > CHAPTER_RESTART_MS || i === 0 ? chapters[i].startMs : chapters[i - 1].startMs;
}
export const nextChapterStart = (chapters: readonly BookChapter[], ms: number): number | undefined => chapters[chapterIndexAt(chapters, ms) + 1]?.startMs;

// ---- skipping, speed -----------------------------------------------------------------------------------------------------------

export const SKIP_MS = 30_000;
export const skipBy = (ms: number, delta: number, total: number): number => Math.min(Math.max(0, ms + delta), Math.max(0, total));

export const RATES = [0.75, 1, 1.25, 1.5, 1.75, 2] as const;
export const cleanRate = (v: unknown): number => {
  const n = Number(v);
  return RATES.includes(n as (typeof RATES)[number]) ? n : 1;
};
/** The next speed of the speed button; after the fastest, back to the slowest. */
export const nextRate = (r: number): number => RATES[(RATES.indexOf(cleanRate(r) as (typeof RATES)[number]) + 1) % RATES.length];
export const rateLabel = (r: number): string => `${String(r).replace('.', ',')}×`;

// ---- saving and resuming -------------------------------------------------------------------------------------------------------

/** The place is sent to the server about this often while playing (and at pause, at the end and when the page closes). */
export const PROGRESS_EVERY_MS = 3000;
/** Less than this left counts as finished. */
export const FINISH_TAIL_MS = 15_000;
/** A resumed book starts a little earlier than where it stopped, so the sentence is not cut in the middle. */
export const REWIND_MS = 3000;

export const isFinished = (ms: number, total: number): boolean => total > 0 && total - ms <= FINISH_TAIL_MS;

/** Whether a place is due to be sent: never the same place twice, and while playing not more often than PROGRESS_EVERY_MS (`force`: pause, end, closing page). */
export function saveDue(o: { now: number; lastAt: number; lastMs: number; ms: number; force?: boolean }): boolean {
  if (o.ms === o.lastMs) return false;
  if (o.force) return true;
  return Math.abs(o.ms - o.lastMs) >= 1000 && o.now - o.lastAt >= PROGRESS_EVERY_MS;
}

/** The saved place in ms: the list may know only a share, the detail knows the length. */
export const placeOf = (p: BookProgress | undefined, total: number): number => (!p ? 0 : p.positionMs > 0 ? p.positionMs : Math.round(p.fraction * Math.max(0, total)));

/** Where "Weiterhören" starts: a finished book starts again; otherwise a little before the saved place. */
export function resumeFrom(p: BookProgress | undefined, total: number): number {
  const at = placeOf(p, total);
  if (!p || p.finished || isFinished(at, total)) return 0;
  return Math.max(0, at - REWIND_MS);
}
export const percent = (p: BookProgress | undefined): number | null => (p && !p.finished && p.fraction > 0 ? Math.max(1, Math.min(99, Math.round(p.fraction * 100))) : null);

/** The parts of an audiobook as the player's queue rows: one row per file, all of one "album" (so they hand over without a gap). */
export function partTracks(card: Pick<BookCard, 'id' | 'title' | 'author' | 'cover'>, parts: readonly BookPart[]): TrackRow[] {
  return parts.map((p) => ({
    id: p.id,
    title: card.title,
    album: { id: card.id, name: card.title },
    artist: { id: '', name: card.author ?? '' },
    discNumber: 1,
    trackNumber: p.index + 1,
    durationMs: p.durationMs,
    cover: card.cover ? { itemId: card.id, tag: card.cover.tag, color: card.cover.color } : undefined,
    isFavorite: false,
    played: false,
    playCount: 0
  }));
}
