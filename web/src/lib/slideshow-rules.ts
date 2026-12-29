// Rules of the photo slideshow: which picture comes next. Clips are skipped (the Swiftly apps' photo show shows pictures only).
import type { Item } from './api/types';

/** Seconds a picture stays before the dissolve. */
export const SLIDE_MS = 5000;
/** Length of the dissolve. */
export const DISSOLVE_MS = 700;

/** Index of the next photo after `from`, or -1 when there is none (the show ends after the last picture). */
export function nextPhoto(items: readonly Pick<Item, 'kind'>[], from: number): number {
  for (let i = from + 1; i < items.length; i++) if (items[i].kind !== 'video') return i;
  return -1;
}
