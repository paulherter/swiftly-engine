// The qualities of a film the server converts while it plays: `transcode/master.m3u8` lists them, and only the one whose pieces are
// asked for is converted.
import { QUALITY_STEPS, type Quality } from './quality';

/** The automatic goes no higher: above it 4K is converted, which is too much for a small server. */
export const AUTO_TOP = 20_000;
/** What a line is taken for that could not be measured. */
const UNKNOWN_LINE_KBPS = 5000;
/** What the first level may need: the share of the line that keeps it running, or the second piece would already change it. */
export const startKbps = (lineKbps: number | undefined): number => (lineKbps || UNKNOWN_LINE_KBPS) * 0.8;

/** Whether this plan is a live conversion that knows several qualities. */
export const isLiveConversion = (p: { method: string; url: string }): boolean => p.method === 'transcode' && p.url.includes('/transcode/main.m3u8');

/** How high the list should reach, so that a later choice or a faster line needs no new start. A little below the file: at its own rate nothing is converted. */
export function room(q: Quality, sourceKbps: number | undefined): number {
  return Math.min(Math.max(q ?? 0, AUTO_TOP), sourceKbps ? Math.max(1, sourceKbps - 1) : Infinity);
}

/** The best level to ask for within what the server `allows`. The list has no step close below its best one, so a chosen one that would be missing is the best. */
export function ladderTop(q: Quality, allowed: number): number {
  if (!q || q >= allowed) return allowed;
  return (QUALITY_STEPS as readonly number[]).includes(q) && q * 5 <= allowed * 4 ? allowed : q;
}

/** The address of the list. `own`: the browser's own player opens a list at its beginning and jumps then, so the place would start the encoder twice. */
export function ladderUrl(url: string, topKbps: number, own = false): string {
  const [path, query] = limitedUrl(url, topKbps).split('?');
  const q = new URLSearchParams(query);
  if (own) q.delete('startMs');
  return `${path.replace(/main\.m3u8$/, 'master.m3u8')}?${q}`;
}

/** The address of the conversion itself with another limit. */
export function limitedUrl(url: string, kbps: number): string {
  const [path, query] = url.split('?');
  const q = new URLSearchParams(query);
  q.set('maxKbps', String(kbps));
  return `${path}?${q}`;
}

/** The levels of a list: rate and address. */
export function readLadder(text: string, base: string): { kbps: number; url: string }[] {
  const out: { kbps: number; url: string }[] = [];
  let kbps = 0;
  for (const l of text.split(/\r?\n/)) {
    if (l.startsWith('#EXT-X-STREAM-INF:')) kbps = Math.round(Number(/[:,]BANDWIDTH=(\d+)/.exec(l)?.[1] ?? 0) / 1000);
    else if (l && !l.startsWith('#')) out.push({ kbps, url: new URL(l, base).href });
  }
  return out;
}

/** The level a player starts on: the chosen one, else the best the line carries, else the smallest. */
export function firstLevel<T extends { kbps: number }>(levels: T[], kbps: number): T | undefined {
  const l = [...levels].sort((a, b) => b.kbps - a.kbps);
  return l.find((x) => x.kbps <= kbps) ?? l.at(-1);
}

/** The piece that holds the place `s`, from a list of pieces. */
export function pieceAt(text: string, base: string, s: number): string | undefined {
  let end = 0;
  let url: string | undefined;
  for (const l of text.split(/\r?\n/)) {
    if (l.startsWith('#EXTINF:')) end += parseFloat(l.slice(8));
    else if (l && !l.startsWith('#')) {
      url = new URL(l, base).href;
      if (end > s) return url;
    }
  }
  return url;
}

/**
 * Asks for the list and for the level it starts on. With `atS` also for the piece at that place, up to its first byte: then the server is
 * converting there, and what runs until now can be let go. Null: nobody answered.
 */
export async function warmLadder(url: string, kbps: number, atS?: number): Promise<Response | null> {
  const get = (u: string) => fetch(u, { credentials: 'same-origin' }).catch(() => null);
  const master = await get(url);
  if (!master?.ok) return master;
  const level = firstLevel(readLadder(await master.text(), new URL(url, location.href).href), kbps);
  if (!level) return master;
  const list = await get(level.url);
  if (!list?.ok || atS === undefined) return list;
  const piece = pieceAt(await list.clone().text(), level.url, atS);
  if (piece) await get(piece).then((r) => r?.body?.cancel()).catch(() => {});
  return list;
}
