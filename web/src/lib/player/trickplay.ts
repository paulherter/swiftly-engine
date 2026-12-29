// The preview pictures of the seek bar, cut from the server's trickplay sheets (plan.trickplay).
import type { PlanTrickplay } from '../api/types';

export type Tile = { sheet: number; x: number; y: number };

/** True when the plan carries usable sheets (otherwise the bar shows no picture). */
export function usable(t: PlanTrickplay | undefined | null): t is PlanTrickplay {
  return !!t && t.thumbnailCount > 0 && t.intervalMs > 0 && t.width > 0 && t.height > 0 && t.tileWidth > 0 && t.tileHeight > 0 && t.urlTemplate.includes('{index}');
}

/** The tile for `ms` of the film: which sheet and the pixel offset inside it. The last tile is the floor for any later time. */
export function tileAt(t: PlanTrickplay, ms: number): Tile {
  const n = Math.min(t.thumbnailCount - 1, Math.max(0, Math.floor(ms / t.intervalMs)));
  const perSheet = t.tileWidth * t.tileHeight;
  const inSheet = n % perSheet;
  return { sheet: Math.floor(n / perSheet), x: (inSheet % t.tileWidth) * t.width, y: Math.floor(inSheet / t.tileWidth) * t.height };
}

export const sheetPath = (t: PlanTrickplay, sheet: number): string => t.urlTemplate.replace('{index}', String(sheet));

/** Left edge (px) for a tip of `width` that hangs at `at` on a bar `bar` wide: it stays inside the bar. */
export function clampTip(at: number, width: number, bar: number): number {
  if (bar <= width) return bar / 2;
  return Math.min(bar - width / 2, Math.max(width / 2, at));
}
