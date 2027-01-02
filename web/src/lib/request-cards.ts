// The cards of the requests page: one for each title and quality, however many people asked for however many seasons of it.
import type { RequestRow, RequestStateName } from './api/types';
import { t } from './i18n';
import { foundNothing, isShared, markOf, searchedWord, seasonName, stateLabel, type Mark, type Standing } from './requests';

export interface AskedPerson { id: string; name: string; picture: boolean }
/** Some seasons of a title that stand at the same point; none for a film or a whole series. */
export interface AskedLine extends Mark { seasons: number[] }
export interface AskedCard {
  key: string;
  /** the request that needs somebody first: the card opens the title with it */
  lead: RequestRow;
  /** those that still say something, newest first */
  requests: RequestRow[];
  /** what needs somebody stands first */
  lines: AskedLine[];
  /** the percent of what loads; 0 while nothing does, or while it is of several seasons together */
  progress: number;
  /** who asked, each once, the newest first; only those whose name the server tells */
  people: AskedPerson[];
  /** the newest request (Unix ms) */
  at: number;
}

/** What stands once: a title in one quality. */
export const titleKey = (r: Pick<RequestRow, 'kind' | 'tmdbId' | 'is4k'>): string => `${r.kind} ${r.tmdbId}${r.is4k ? ' 4k' : ''}`;
const isDead = (r: RequestRow): boolean => r.state === 'declined' || r.state === 'failed';
const ORDER: RequestStateName[] = ['pending', 'failed', 'processing', 'approved', 'declined', 'partially_available', 'available'];
const rank = (r: Pick<RequestRow, 'state' | 'error'>): number => (foundNothing(r) ? 1.5 : ORDER.indexOf(r.state));

/** Without those that were declined or failed and were asked for again since: the newer one speaks for them. */
function counting(newestFirst: RequestRow[]): RequestRow[] {
  const out: RequestRow[] = [];
  const said = (n?: number) => out.some((o) => !o.seasons.length || n === undefined || o.seasons.some((s) => s.season === n));
  for (const r of newestFirst) {
    const over = isDead(r) && out.length > 0 && (r.seasons.length ? r.seasons.every((s) => said(s.season)) : said());
    if (!over) out.push(r);
  }
  return out;
}

/** The seasons by where they stand. A request of which a part is here says it for each of its seasons. */
function linesOf(l: RequestRow[]): AskedLine[] {
  type Part = Standing & { shared?: boolean; seasons: number[] };
  const parts = l.flatMap((r): Part[] => {
    const { error, progress, completed, searchedAt } = r;
    if (r.kind === 'movie' || !r.seasons.length) return [{ state: r.state, error, progress, completed, searchedAt, notOut: r.notOut, seasons: [] }];
    const part = r.state === 'partially_available';
    return r.seasons.map((s) => ({ state: part ? (s.state as RequestStateName) : r.state, error, progress, completed, shared: isShared(r), notOut: s.notOut, seasons: [s.season] }));
  });
  const out: AskedLine[] = [];
  for (const p of parts.sort((a, b) => rank(a) - rank(b))) {
    const { text: word, tone } = p.seasons.length ? markOf(p) : stateLabel(p);
    const text = searchedWord(p) || word;
    const old = out.find((x) => x.text === text && x.tone === tone && !x.seasons.length === !p.seasons.length);
    if (old) old.seasons = [...new Set([...old.seasons, ...p.seasons])];
    else out.push({ text, tone, seasons: p.seasons });
  }
  return out;
}

function peopleOf(l: RequestRow[]): AskedPerson[] {
  const out = new Map<string, AskedPerson>();
  for (const r of l) if (r.userId && r.userName && !out.has(r.userId)) out.set(r.userId, { id: r.userId, name: r.userName, picture: r.hasAvatar === true });
  return [...out.values()];
}

/** One card for each title and quality, in the order the first request of each stands in the list. */
export function askedCards(rows: RequestRow[]): AskedCard[] {
  const by = new Map<string, RequestRow[]>();
  for (const r of rows) by.set(titleKey(r), [...(by.get(titleKey(r)) ?? []), r]);
  return [...by].map(([key, all]) => {
    const requests = counting([...all].sort((a, b) => b.createdAt - a.createdAt));
    const lead = [...requests].sort((a, b) => rank(a) - rank(b))[0]!;
    return { key, lead, requests, lines: linesOf(requests), progress: Math.min(100, Math.max(0, ...requests.map((r) => (r.state === 'processing' && !isShared(r) && r.progress) || 0))), people: peopleOf(requests), at: requests[0]!.createdAt };
  });
}

/** The two rows: a title of which something waits stands there with everything that was asked of it, and only there. */
export function askedRows(waiting: RequestRow[], latest: RequestRow[]): { waiting: AskedCard[]; latest: AskedCard[] } {
  const waits = new Set(waiting.map(titleKey));
  return { waiting: askedCards([...waiting, ...latest.filter((r) => waits.has(titleKey(r)))]), latest: askedCards(latest.filter((r) => !waits.has(titleKey(r)))) };
}

/** The names only help where somebody else asked, too. */
export const manyPeople = (rows: Pick<RequestRow, 'userId'>[], me: string | undefined): boolean => rows.some((r) => !!r.userId && r.userId !== me);

/** "Staffel 5", "Staffeln 1–4, 6", "Staffel 2, Specials". */
export function seasonsText(seasons: number[]): string {
  const n = [...new Set(seasons)].sort((a, b) => a - b);
  const runs: number[][] = [];
  for (const x of n.filter((s) => s > 0)) {
    const last = runs.at(-1);
    if (last && last.at(-1) === x - 1) last.push(x);
    else runs.push([x]);
  }
  const words = runs.map((r) => (r.length > 2 ? `${r[0]}–${r.at(-1)}` : r.join(', '))).join(', ');
  return [words && (/\D/.test(words) ? t('Staffeln {n}', { n: words }) : t('Staffel {n}', { n: words })), n.includes(0) && seasonName(0)].filter(Boolean).join(', ');
}
