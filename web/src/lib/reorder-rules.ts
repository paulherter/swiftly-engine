// Rules of drag-to-reorder in a grid: which slot is under the pointer, where every other tile makes room. Pure, so tested without a browser.
export type Box = { left: number; top: number; width: number; height: number };

/** The slot whose box holds the point; in a gap between boxes, the one with the nearest centre. */
export function slotAt(boxes: Box[], x: number, y: number): number {
  if (!boxes.length) return -1;
  let best = 0;
  let bestD = Infinity;
  for (let i = 0; i < boxes.length; i++) {
    const b = boxes[i];
    if (x >= b.left && x <= b.left + b.width && y >= b.top && y <= b.top + b.height) return i;
    const d = (x - (b.left + b.width / 2)) ** 2 + (y - (b.top + b.height / 2)) ** 2;
    if (d < bestD) {
      bestD = d;
      best = i;
    }
  }
  return best;
}

/** The slot tile `i` takes while tile `from` is held over slot `to`. */
export function slotWhile(i: number, from: number, to: number): number {
  if (i === from) return to;
  if (from < to && i > from && i <= to) return i - 1;
  if (from > to && i >= to && i < from) return i + 1;
  return i;
}

/** The list after tile `from` moved to slot `to`. */
export function moved<T>(list: readonly T[], from: number, to: number): T[] {
  const out = [...list];
  const [x] = out.splice(from, 1);
  out.splice(to, 0, x);
  return out;
}

/** Pixels to scroll per frame while the pointer is inside `edge` px of the viewport's top or bottom (negative = up). */
export function edgeScroll(y: number, height: number, edge = 90, max = 18): number {
  if (y < edge) return -Math.ceil((max * (edge - Math.max(0, y))) / edge);
  if (y > height - edge) return Math.ceil((max * (Math.min(height, y) - (height - edge))) / edge);
  return 0;
}
