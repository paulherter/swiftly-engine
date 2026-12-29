// Time maths and small decisions of the Live TV guide. The server sends the programmes; this file only places them.
import type { LiveChannel, LiveProgram } from './api/livetv';

/** The guide shows this many hours from the start of the current half hour. */
export const GUIDE_HOURS = 6;
/** Pixels per minute: one hour is 240 px, the six hours are 1440 px wide. */
export const PX_PER_MIN = 4;
const MIN = 60_000;
const HALF_HOUR = 30 * MIN;

/** The window: from the start of the current half hour for `GUIDE_HOURS`. */
export function guideWindow(now: number, hours = GUIDE_HOURS): { from: number; to: number } {
  const from = Math.floor(now / HALF_HOUR) * HALF_HOUR;
  return { from, to: from + hours * 60 * MIN };
}

/** Where a programme sits in a row, clipped to the window; `null` when it lies outside. */
export function cellBox(p: Pick<LiveProgram, 'startMs' | 'endMs'>, from: number, to: number, pxPerMin = PX_PER_MIN): { left: number; width: number; cutStart: boolean; cutEnd: boolean } | null {
  if (p.endMs <= from || p.startMs >= to || p.endMs <= p.startMs) return null;
  const s = Math.max(p.startMs, from);
  const e = Math.min(p.endMs, to);
  return {
    left: Math.round(((s - from) / MIN) * pxPerMin),
    width: Math.max(2, Math.round(((e - s) / MIN) * pxPerMin)),
    cutStart: p.startMs < from,
    cutEnd: p.endMs > to
  };
}

/** The hour marks of the time bar: every full hour inside the window, with its place. */
export function hourMarks(from: number, to: number, pxPerMin = PX_PER_MIN): { ms: number; left: number }[] {
  const marks: { ms: number; left: number }[] = [];
  const hour = 60 * MIN;
  for (let ms = Math.ceil(from / hour) * hour; ms < to; ms += hour) marks.push({ ms, left: Math.round(((ms - from) / MIN) * pxPerMin) });
  return marks;
}

/** The place of "now" in the row, or `null` when now is outside the window. */
export function nowLeft(now: number, from: number, to: number, pxPerMin = PX_PER_MIN): number | null {
  return now < from || now >= to ? null : Math.round(((now - from) / MIN) * pxPerMin);
}

/** How far a programme has run, 0 to 1 (0 before it starts, 1 after it ended). */
export function progress(p: Pick<LiveProgram, 'startMs' | 'endMs'>, now: number): number {
  if (p.endMs <= p.startMs || now <= p.startMs) return 0;
  return Math.min(1, (now - p.startMs) / (p.endMs - p.startMs));
}

export const onAir = (p: Pick<LiveProgram, 'startMs' | 'endMs'>, now: number): boolean => p.startMs <= now && now < p.endMs;

/** "20:15" in the local time of the browser. */
export function clockTime(ms: number): string {
  const d = new Date(ms);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

/** Favourites first, the rest in the server's order (the sort is stable). */
export function favouritesFirst<T extends Pick<LiveChannel, 'favorite'>>(channels: T[]): T[] {
  return [...channels.filter((c) => c.favorite), ...channels.filter((c) => !c.favorite)];
}

/** Today's guide begins this many minutes before now: the name of the running programme stands right of the line. */
export const BEFORE = 4;
/** Today's guide runs this far ahead; another day is shown whole. */
export const AHEAD_HOURS = 12;

/** Midnight (local time) of the day `days` after the one of `ms`. A day with a clock change keeps its 23 or 25 hours. */
export function dayStart(ms: number, days = 0): number {
  const d = new Date(ms);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + days).getTime();
}
/** How many days (by the calendar) `ms` lies after `now`: 0 today, 1 tomorrow. */
export const daysAway = (ms: number, now: number): number => Math.round((dayStart(ms) - dayStart(now)) / (24 * 60 * MIN));

/** The time on show: today from just before now, across midnight; another day (its midnight in `day`) from midnight to midnight. */
export function dayWindow(day: number, now: number): { from: number; to: number } {
  if (day) return { from: day, to: dayStart(day, 1) };
  const from = Math.floor(now / MIN) * MIN - BEFORE * MIN;
  return { from, to: from + AHEAD_HOURS * 60 * MIN };
}

/** The days a guide that ends at `end` can show after today, as their midnights. At most a week. */
export function daysAhead(end: number | undefined, now: number): number[] {
  const l: number[] = [];
  for (let n = 1; n < 7 && dayStart(now, n) < (end ?? 0); n++) l.push(dayStart(now, n));
  return l;
}

/** The half hours of the ruler with their place in minutes; those under the pill of the current time are left out. */
export function halfHours(from: number, to: number, clear = 0): { ms: number; at: number }[] {
  const marks: { ms: number; at: number }[] = [];
  for (let ms = Math.ceil(from / HALF_HOUR) * HALF_HOUR; ms < to; ms += HALF_HOUR) if ((ms - from) / MIN >= clear) marks.push({ ms, at: (ms - from) / MIN });
  return marks;
}
