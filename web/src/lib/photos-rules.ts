// Rules of the photo page: months, justified rows, the lines of the info sheet. Pure functions, so they are tested without a browser.
import type { Item, PhotoInfo } from './api/types';

/** The date a photo counts under: taken (EXIF), else the file's date. */
export const takenOf = (i: Item): number => i.premiereAt ?? i.modifiedAt;

/** Width over height of the picture as it is shown (upright). Unknown sizes count as 3:2. */
export function ratioOf(i: Item): number {
  const w = i.image?.width;
  const h = i.image?.height;
  return w && h && w > 0 && h > 0 ? Math.min(4, Math.max(0.4, w / h)) : 1.5;
}

export type Month = { key: string; at: number; items: Item[] };

/** Newest month first, newest photo first inside it. The camera clock is read as UTC, so months are cut in UTC. */
export function groupByMonth(items: Item[]): Month[] {
  const sorted = [...items].sort((a, b) => takenOf(b) - takenOf(a) || a.title.localeCompare(b.title));
  const out: Month[] = [];
  for (const i of sorted) {
    const d = new Date(takenOf(i));
    const key = `${d.getUTCFullYear()}-${String(d.getUTCMonth() + 1).padStart(2, '0')}`;
    const last = out[out.length - 1];
    if (last?.key === key) last.items.push(i);
    else out.push({ key, at: Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), 1), items: [i] });
  }
  return out;
}

export type Cell = { item: Item; w: number; h: number };
export type Row = { cells: Cell[]; h: number };

/** Justified rows: every row is as high as it needs to be to fill `width` exactly; the last row keeps the target height (never stretched). */
export function justify(items: Item[], width: number, target: number, gap: number): Row[] {
  if (width <= 0) return [];
  const rows: Row[] = [];
  let cur: Item[] = [];
  let sum = 0;
  const flush = (fill: boolean) => {
    if (cur.length === 0) return;
    const free = width - gap * (cur.length - 1);
    const h = fill ? free / sum : Math.min(target, free / sum);
    rows.push({ h, cells: cur.map((item) => ({ item, h, w: ratioOf(item) * h })) });
    cur = [];
    sum = 0;
  };
  for (const i of items) {
    cur.push(i);
    sum += ratioOf(i);
    if (sum * target + gap * (cur.length - 1) >= width) flush(true);
  }
  flush(false);
  return rows;
}

export const rowsHeight = (rows: Row[], gap: number): number => rows.reduce((a, r) => a + r.h, 0) + gap * Math.max(0, rows.length - 1);

/** "1/250 s" for short exposures, "2 s" for long ones. */
export function exposure(s: number): string {
  if (!(s > 0)) return '';
  if (s >= 1) return `${Number.isInteger(s) ? s : s.toFixed(1)} s`;
  return `1/${Math.round(1 / s)} s`;
}

/** "48.1374° N, 11.5755° E". */
export function place(lat: number, lon: number, fmt: (n: number) => string): string {
  return `${fmt(Math.abs(lat))}° ${lat < 0 ? 'S' : 'N'}, ${fmt(Math.abs(lon))}° ${lon < 0 ? 'W' : 'E'}`;
}

/** The camera as one line; the model often repeats the make ("Apple iPhone 14" / make "Apple"). */
export function camera(i: PhotoInfo): string {
  const make = (i.cameraMake ?? '').trim();
  const model = (i.cameraModel ?? '').trim();
  if (!model) return make;
  return make && !model.toLowerCase().startsWith(make.toLowerCase()) ? `${make} ${model}` : model;
}

/** Aperture, focal length, exposure and ISO in one line. */
export function lensLine(i: PhotoInfo): string {
  const parts: string[] = [];
  if (i.focalLength) parts.push(`${Math.round(i.focalLength)} mm`);
  if (i.aperture) parts.push(`f/${Number(i.aperture.toFixed(1))}`);
  if (i.exposureTime) parts.push(exposure(i.exposureTime));
  if (i.iso) parts.push(`ISO ${i.iso}`);
  return parts.join(' · ');
}

/** Zoom keeps the point under the pointer where it is: new pan for scale `from` to `to` around (cx, cy) measured from the centre. */
export function zoomAround(tx: number, ty: number, from: number, to: number, cx: number, cy: number): { tx: number; ty: number } {
  const k = to / from;
  return { tx: cx - (cx - tx) * k, ty: cy - (cy - ty) * k };
}

/** Keeps a pan inside what the zoomed picture covers. */
export function clampPan(tx: number, ty: number, scale: number, w: number, h: number): { tx: number; ty: number } {
  if (scale <= 1) return { tx: 0, ty: 0 };
  const mx = (w * (scale - 1)) / 2;
  const my = (h * (scale - 1)) / 2;
  return { tx: Math.max(-mx, Math.min(mx, tx)), ty: Math.max(-my, Math.min(my, ty)) };
}
