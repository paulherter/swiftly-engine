// Display math for the plan's chapters (which chapters exist is decided by the server with `ChapterBar::usable`): the one
// running at a time, where the line is cut, its pieces. Pure.

import type { PlanChapter } from '#lib/api/types';

/** A chapter as the player uses it: start in seconds, the name the file gives ('' = none, the list numbers it). */
export type Chapter = { from: number; name: string };

const PLAY = 0.001;

/** The plan's chapters (the server already decided which ones are usable, `ChapterBar::usable`) as the player draws them. */
export function planChapters(list: PlanChapter[] | undefined): Chapter[] {
  return (list ?? []).map((c) => ({ from: c.startMs / 1000, name: c.name ?? '' }));
}

/** Index of the chapter that plays at `spot` seconds, -1 before the first one. */
export function chapterAt(spot: number, chapters: Chapter[]): number {
  if (!Number.isFinite(spot)) return -1;
  for (let i = chapters.length - 1; i >= 0; i--) if (chapters[i].from <= spot + PLAY) return i;
  return -1;
}

/** Where the track is cut, as shares of the runtime: every start strictly inside it (0 and the end dropped). */
export function cutShares(chapters: Chapter[], duration: number): number[] {
  if (!(duration > 0)) return [];
  return chapters.map((c) => c.from).filter((f) => f > 0 && f < duration).map((f) => f / duration);
}

/** A piece narrower than this (px) is not cut out of the line. */
const MIN_PIECE = 8;

/** The line in pieces, one per chapter (shares of the runtime); a line `width` px wide has no piece under 8 px. */
export function trackPieces(chapters: Chapter[], duration: number, width: number): { from: number; to: number }[] {
  const cuts = [0];
  for (const c of cutShares(chapters, duration)) {
    if (width > 0 && ((c - cuts[cuts.length - 1]) * width < MIN_PIECE || (1 - c) * width < MIN_PIECE)) continue;
    cuts.push(c);
  }
  return cuts.map((from, n) => ({ from, to: cuts[n + 1] ?? 1 }));
}
