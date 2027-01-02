import { t } from './i18n';
import type { RequestRow } from './api/types';
import { askedCards, titleKey, type AskedCard } from './request-cards';

// What the requests of a person add to the start page: the rules of the Player (crates/swiftly-vm seerr_lists.rs).

/** One's own requests, what was closed, and what waits for this person as a manager. */
export interface WishBlock { rows: RequestRow[]; closed: string[]; /** when this person first looked for arrivals (Unix ms) */ since: number; waiting: number; problems: number }

/** Arrivals are looked for among so many of the newest requests, and so many show at once. */
const NEWEST = 20;
const CARDS = 5;
/** So long a title that arrived is news. */
const NEWS = 14 * 86_400_000;
/** The server keeps no more closed ones. */
const CLOSED = 64;
/** So long a fulfilled request may wait for its title in the library before it leaves the row. */
const LANDING = 600_000;

const byAge = (l: RequestRow[]) => [...l].sort((a, b) => b.createdAt - a.createdAt);

/** "… ist da": fulfilled, playable and not closed yet; what arrived last comes first. Only news: nothing that was here
 * before the first look, nothing older than two weeks, nothing brought along from a Seerr. */
export const arrivals = (b: Pick<WishBlock, 'rows' | 'closed' | 'since'>, now: number): RequestRow[] =>
  byAge(b.rows)
    .slice(0, NEWEST)
    .filter((r) => r.state === 'available' && !!r.itemId && !b.closed.includes(r.id) && !r.imported && (r.updatedAt ?? 0) > Math.max(b.since, now - NEWS))
    .sort((x, y) => (y.updatedAt ?? 0) - (x.updatedAt ?? 0))
    .slice(0, CARDS);

/** Fulfilled a moment ago, the library does not have it yet. */
export const landing = (r: RequestRow, now: number): boolean => r.state === 'available' && !r.itemId && now - (r.updatedAt ?? 0) < LANDING;

/** "Meine Anfragen": what is under way. What loads comes first, then what is searched, then what waits for a yes. A title stands once, with its request that is furthest. */
export function underWay(rows: RequestRow[], now: number): RequestRow[] {
  const rank = (r: RequestRow) => (landing(r, now) || (r.state === 'processing' && r.progress) ? 0 : r.state === 'processing' || (r.state === 'approved' && !r.error) ? 1 : r.state === 'approved' || r.state === 'pending' ? 2 : 3);
  const l = byAge(rows)
    .filter((r) => rank(r) < 3)
    .sort((a, b) => rank(a) - rank(b));
  return l.filter((r, i) => l.findIndex((x) => titleKey(x) === titleKey(r)) === i);
}

/** The same as cards, in the same order, with everybody who waits for the title. */
export function askedAhead(rows: RequestRow[], now: number): AskedCard[] {
  const cards = askedCards(rows.filter((r) => underWay([r], now).length));
  return underWay(rows, now).flatMap((r) => cards.find((c) => c.key === titleKey(r)) ?? []);
}

/** The line of a manager: "3 Anfragen · 1 Problem". Null when nothing waits. */
export function attention({ waiting, problems }: Pick<WishBlock, 'waiting' | 'problems'>): { text: string; count: number } | null {
  if (waiting + problems === 0) return null;
  const text = [
    waiting > 0 && (waiting === 1 ? t('{n} Anfrage', { n: 1 }) : t('{n} Anfragen', { n: waiting })),
    problems > 0 && (problems === 1 ? t('{n} Problem', { n: 1 }) : t('{n} Probleme', { n: problems }))
  ];
  return { text: text.filter(Boolean).join(' · '), count: waiting + problems };
}

export const closing = (closed: string[], id: string): string[] => [...closed.filter((x) => x !== id), id].slice(-CLOSED);
