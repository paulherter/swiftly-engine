import { v1 } from '../api/client';
import type { MusicHome } from '../api/music';

let on: { p: Promise<MusicHome>; at: number } | undefined;
/** Longer ago than this somebody only passed over the link. */
const FRESH_MS = 10_000;

/** The router opens the start page of music: its rows are asked for beside the frame, which waits for an answer of its own first. */
export function musicHomeAhead(): void {
  if (on && Date.now() - on.at < FRESH_MS) return;
  const p = v1.musicHome();
  const mine = { p, at: Date.now() };
  on = mine;
  // What failed is not handed out: the page asks anew.
  p.catch(() => void (on === mine && (on = undefined)));
}
/** That answer, handed out once, or a new one. */
export function musicHomeSoon(): Promise<MusicHome> {
  const p = on && Date.now() - on.at < FRESH_MS ? on.p : v1.musicHome();
  on = undefined;
  return p;
}
