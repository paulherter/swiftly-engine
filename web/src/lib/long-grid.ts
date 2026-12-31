// Of a long grid only the rows near the window are built; the rest is room of the same height. A library that was read down to its
// two thousandth title would otherwise be laid out whole with every step of a scroll, and built whole on every way back to it.

/** How a grid lies: its columns, and the height of one row with the gap below it. */
export type GridShape = { cols: number; pitch: number; /** the gap alone */ gap: number };
export type Stretch = { from: number; to: number; /** px of the rows that are not built */ before: number; after: number };

/** Up to this many everything is built: the browser's own search and a screen reader have the whole list. */
export const WHOLE = 200;
/** Built before the grid has been measured. */
const FIRST = 60;
/** Whole steps of rows, so not every row that passes changes the list. */
const STEP = 2;

/** `gone`: how far the upper edge of the window is below the upper edge of the grid. */
export function stretch(total: number, shape: GridShape | undefined, gone: number, height: number): Stretch {
  if (total <= WHOLE) return { from: 0, to: total, before: 0, after: 0 };
  if (!shape) return { from: 0, to: FIRST, before: 0, after: 0 };
  const { cols, pitch } = shape;
  const rows = Math.ceil(total / cols);
  // A window and a half on both sides: a flick is never faster than the next rows are built.
  const ahead = height * 1.5;
  const need = Math.ceil((height + 2 * ahead) / pitch / STEP) * STEP + STEP;
  const top = Math.max(0, Math.min(rows - need, Math.floor((gone - ahead) / pitch / STEP) * STEP));
  const end = Math.min(rows, top + need);
  return { from: top * cols, to: Math.min(total, end * cols), before: top * pitch, after: (rows - end) * pitch };
}

/** What stands in the grid: one stretch, or two with room `between` them. */
export type Laid = { runs: { from: number; to: number }[]; before: number; between: number; after: number };

/** The rows near the window and those around the title `held` (it has the focus: it stays built, and so do its neighbours, or the next
 *  press of Tab or Enter would go nowhere). */
export function laid(s: Stretch, total: number, shape: GridShape | undefined, held: number): Laid {
  const { before, after } = s;
  const near = { from: s.from, to: s.to };
  if (!shape || held < 0 || total <= WHOLE) return { runs: [near], before, between: 0, after };
  const { cols, pitch, gap } = shape;
  const rows = Math.ceil(total / cols);
  const row = Math.floor(held / cols);
  const own = { from: Math.max(0, row - 1) * cols, to: Math.min(total, (row + 2) * cols) };
  const ends = (run: { to: number }) => (rows - Math.ceil(run.to / cols)) * pitch;
  // They touch: one stretch, longer than usual.
  if (own.to >= near.from && own.from <= near.to) {
    const run = { from: Math.min(own.from, near.from), to: Math.max(own.to, near.to) };
    return { runs: [run], before: (run.from / cols) * pitch, between: 0, after: ends(run) };
  }
  const runs = own.from < near.from ? [own, near] : [near, own];
  // The room between them is an item of the grid itself, with the gap below it.
  return { runs, before: (runs[0].from / cols) * pitch, between: ((runs[1].from - runs[0].to) / cols) * pitch - gap, after: ends(runs[1]) };
}

/** The place of a title in the grid, px below its upper edge. */
export const placeOf = (n: number, { cols, pitch }: GridShape): number => Math.floor(n / cols) * pitch;
/** The first title of the row that lies `y` px below the upper edge of the grid. */
export const titleAt = (y: number, total: number, { cols, pitch }: GridShape): number => Math.max(0, Math.min(Math.ceil(total / cols) - 1, Math.floor(y / pitch))) * cols;

/** Read from the styles, not from the places on the screen: those are smaller while the page still settles. */
export function shapeOf(grid: HTMLElement, tile = '.tile'): GridShape | undefined {
  const one = grid.querySelector(tile);
  if (!one) return undefined;
  const [g, c] = [getComputedStyle(grid), getComputedStyle(one)];
  const pitch = [c.height, c.marginTop, c.marginBottom, g.rowGap].reduce((n, v) => n + (parseFloat(v) || 0), 0);
  return pitch > 0 ? { cols: g.gridTemplateColumns.split(' ').length, pitch, gap: parseFloat(g.rowGap) || 0 } : undefined;
}

/** How far down the page an element stands, by its layout: while the page settles, its place on the screen is a hundredth nearer, which
 *  far down is more than a window. */
export function depthOf(el: HTMLElement): number {
  let y = 0;
  for (let e: HTMLElement | null = el; e; e = e.offsetParent as HTMLElement | null) y += e.offsetTop;
  return y;
}
