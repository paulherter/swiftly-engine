// Books and audiobooks (API: /swiftly/v1/books/**, crates/swiftly-proto/src/v1/books.rs). EVERY call and every wire shape of the books
// page lives in this file, so a change of the engine's answer touches only this file; `norm*` turns the wire into what the page uses.
import { api, call, sendKeepalive } from './core';

export type BookKind = 'book' | 'audiobook';
export type BookFormat = 'epub' | 'pdf' | 'audio';
/** Where a person is in a book: 0..1 of the whole, the place in the whole book (audio) and whether it is finished. */
export interface BookProgress { fraction: number; positionMs: number; finished: boolean }
export interface BookCover { tag: string; color?: string; width?: number; height?: number }
export interface BookCard { id: string; title: string; author?: string; series?: string; seriesIndex?: number; kind: BookKind; cover?: BookCover; progress?: BookProgress; format?: string; durationMs?: number }
export interface BookPart { id: string; index: number; durationMs: number }
export interface BookChapter { title: string; startMs: number }
export interface BookDetail { description?: string; narrator?: string; year?: number; parts: BookPart[]; chapters: BookChapter[]; format: BookFormat; downloadAllowed: boolean }

interface WireUserData { positionMs?: number; played?: boolean; percent?: number; fraction?: number }
interface WireCard { id: string; kind: string; title: string; author?: string; narrator?: string; series?: string; seriesNo?: number; year?: number; format?: string; durationMs?: number; partCount?: number; cover?: { tag: string; blurhash?: string } | null; userData?: WireUserData | null }
interface WireDetail { book: WireCard; overview?: string; parts?: { fileId: string; partNo: number; durationMs: number; offsetMs: number }[]; chapters?: { startMs: number; title: string }[]; canDownload?: boolean }
interface WirePlay { parts: { fileId: string; partNo: number; url: string; durationMs: number }[] }

/** What the server knows of a place: a share, a position or "played"; a book without a place has none. */
export function normProgress(raw: WireUserData | number | null | undefined, totalMs = 0): BookProgress | undefined {
  if (raw == null) return undefined;
  const u: WireUserData = typeof raw === 'number' ? { fraction: raw } : raw;
  const positionMs = Math.max(0, u.positionMs ?? 0);
  const finished = u.played ?? false;
  const fraction = finished ? 1 : Math.min(1, u.fraction ?? (u.percent !== undefined ? u.percent / 100 : totalMs > 0 ? positionMs / totalMs : 0));
  return fraction > 0 || positionMs > 0 || finished ? { fraction, positionMs, finished } : undefined;
}

export function normCard(r: WireCard): BookCard {
  const audio = r.kind === 'audiobook';
  return {
    id: r.id, title: r.title, author: r.author || undefined, series: r.series || undefined, seriesIndex: r.seriesNo ?? undefined, kind: audio ? 'audiobook' : 'book',
    cover: r.cover ? { tag: r.cover.tag } : undefined, progress: normProgress(r.userData, r.durationMs ?? 0), format: r.format, durationMs: r.durationMs
  };
}

const formatOf = (c: WireCard): BookFormat => (c.kind === 'audiobook' ? 'audio' : c.format?.toLowerCase() === 'pdf' ? 'pdf' : 'epub');

export const booksApi = {
  /** Every book and audiobook this person may see (pages of 500 until all are in). */
  async books(): Promise<BookCard[]> {
    const out: BookCard[] = [];
    for (let start = 0; ; ) {
      const p = await call<{ items: WireCard[]; total: number; start?: number }>('GET', `/books?sort=title&start=${start}&limit=500`);
      out.push(...p.items.map(normCard));
      start += p.items.length;
      if (p.items.length === 0 || start >= p.total) return out;
    }
  },
  async book(id: string): Promise<{ card: BookCard; d: BookDetail }> {
    const w = await call<WireDetail>('GET', `/books/${id}`);
    const parts = (w.parts ?? []).map((p) => ({ id: p.fileId, index: p.partNo, durationMs: p.durationMs })).sort((a, b) => a.index - b.index);
    const card = normCard(w.book);
    const total = parts.reduce((n, p) => n + p.durationMs, 0);
    card.progress = normProgress(w.book.userData, total);
    return { card, d: { description: w.overview, narrator: w.book.narrator, year: w.book.year, parts, chapters: (w.chapters ?? []).map((c) => ({ title: c.title, startMs: c.startMs })), format: formatOf(w.book), downloadAllowed: w.canDownload ?? true } };
  },
  /** The signed address of every part (Range works), by file id. For an e-book there is one part: its address opens the file. 403: no right to load files. */
  play: (id: string) => call<WirePlay>('POST', `/books/${id}/play`, {}).then((r) => Object.fromEntries(r.parts.map((p) => [p.fileId, p.url]))),
  /** The place in the whole audiobook (not in one part). */
  putProgress: (id: string, positionMs: number, played = false) => call<void>('PUT', `/books/${id}/progress`, played ? { positionMs, played } : { positionMs }),
  /** The same save, sent so it survives a closing page. */
  putProgressKeepalive: (id: string, positionMs: number, played = false) => sendKeepalive('PUT', `/books/${id}/progress`, played ? { positionMs, played } : { positionMs }),
  coverUrl: (id: string, tag: string, width: number) => api(`/images/${id}/primary?maxWidth=${width}&tag=${encodeURIComponent(tag)}`)
};
