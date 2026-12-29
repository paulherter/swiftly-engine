import type { DiscoverCard, DiscoverDetail, RequestRow, RequestStateName } from './api/types';
import { percent } from './format';
import { lang, t } from './i18n';
import type { ApproveChoices, AutoResult, RequestEdit } from './api/requests';

/** Words and tone of a request's state (as in the design: orange waits, accent runs, red failed). */
export type Tone = 'wait' | 'run' | 'ok' | 'bad';
/** `short` = for the small badge on a poster (design: "wartet", "62 %"). */
export function stateLabel(r: Pick<RequestRow, 'state' | 'progress'>, short = false): { text: string; tone: Tone } {
  if (short) {
    const n = r.progress != null ? Math.round(r.progress) : null;
    const m: Record<RequestStateName, [string, Tone]> = {
      pending: [t('wartet'), 'wait'],
      approved: [t('freigegeben'), 'run'],
      processing: [n !== null ? percent(n) : t('wird geholt'), 'run'],
      partially_available: [t('teilweise'), 'ok'],
      available: [t('da'), 'ok'],
      declined: [t('abgelehnt'), 'bad'],
      failed: [t('Fehler'), 'bad']
    };
    return { text: m[r.state][0], tone: m[r.state][1] };
  }
  const s: RequestStateName = r.state;
  switch (s) {
    case 'pending':
      return { text: t('Wartet auf Freigabe'), tone: 'wait' };
    case 'approved':
      return { text: t('Freigegeben'), tone: 'run' };
    case 'processing':
      return { text: r.progress != null ? t('Wird geholt · {n} %', { n: Math.round(r.progress) }) : t('Wird geholt'), tone: 'run' };
    case 'partially_available':
      return { text: t('Teilweise da'), tone: 'ok' };
    case 'available':
      return { text: t('Da'), tone: 'ok' };
    case 'declined':
      return { text: t('Abgelehnt'), tone: 'bad' };
    case 'failed':
      return { text: t('Fehlgeschlagen'), tone: 'bad' };
  }
}

/** The word on a tile and beside a name: "wartet", "62 %", "wird gesucht". An approved request with a note was
 * not taken by Radarr or Sonarr yet (`dispatch` in engine-requests keeps the reason there): nobody searches, it waits. */
export function markOf(r: { state: RequestStateName; progress?: number | null; error?: string | null }): { text: string; tone: Tone } {
  switch (r.state) {
    case 'pending':
      return { text: t('wartet'), tone: 'wait' };
    case 'approved':
      return r.error ? { text: t('wartet'), tone: 'wait' } : { text: t('wird gesucht'), tone: 'run' };
    case 'processing':
      if (foundNothing(r)) return { text: t('nichts gefunden'), tone: 'wait' };
      return { text: r.progress ? percent(Math.round(r.progress)) : t('wird gesucht'), tone: 'run' };
    case 'partially_available':
      return { text: t('teilweise da'), tone: 'run' };
    case 'available':
      return { text: t('da'), tone: 'ok' };
    case 'declined':
      return { text: t('abgelehnt'), tone: 'bad' };
    case 'failed':
      return { text: t('fehlgeschlagen'), tone: 'bad' };
  }
}
export const TONES: Record<Tone, string> = { wait: 'var(--color-status-warning)', run: 'var(--color-accent-base)', ok: 'var(--color-accent-base)', bad: 'var(--color-status-error)' };

/** The colour (degrees) of a title without a picture: always the same one for the same title. */
export const hueOf = (tmdbId: number): number => (tmdbId * 137) % 360;

/** What the page of a title shows of its requests: the one a link names, else the one that waits, else the newest that is alive, else the newest. */
export function pickRequest(all: RequestRow[], c: Pick<DiscoverCard, 'kind' | 'tmdbId'>, id = ''): RequestRow | null {
  const l = all.filter((r) => r.kind === c.kind && r.tmdbId === c.tmdbId).sort((a, b) => b.createdAt - a.createdAt);
  const dead = (r: RequestRow) => r.state === 'declined' || r.state === 'failed';
  return l.find((r) => r.id === id) ?? l.find(isWaiting) ?? l.find((r) => !dead(r)) ?? l[0] ?? null;
}

/** An old request whose title has left the server since: it no longer says anything, the title can be asked for again. */
export const isPast = (r: Pick<RequestRow, 'state'> | null, d: Pick<DiscoverDetail, 'inLibrary' | 'only4k' | 'request'>): boolean => r?.state === 'available' && (!d.inLibrary || !!d.only4k) && !d.request;

/** The seasons a request can be about, with what already is the case. The specials only where the admin allows them. `mark` 'have' and 'asked' cannot be picked. */
export interface SeasonPick { number: number; episodes: number; have: number; mark: '' | 'part' | 'have' | 'asked' }
export function seasonPicks(d: Pick<DiscoverDetail, 'seasons' | 'seasonsHave' | 'seasonStatus' | 'options'>): SeasonPick[] {
  // The server names the specials beside the seasons, not among them.
  const beside = d.seasons.some((s) => s.number === 0) ? [] : (d.seasonStatus ?? []).filter((x) => x.season === 0).map((x) => ({ number: 0, episodes: x.episodes }));
  return [...d.seasons, ...beside]
    .filter((s) => s.number > 0 || d.options?.specials !== false)
    .map((s) => {
      const row = d.seasonStatus?.find((x) => x.season === s.number);
      const st = row?.status;
      const have = d.seasonsHave.find((h) => h.season === s.number)?.episodes ?? 0;
      const all = st ? st === 'available' : s.episodes > 0 && have >= s.episodes;
      return { number: s.number, episodes: s.episodes, have, mark: all ? 'have' : row?.asked || st === 'requested' || st === 'pending' ? 'asked' : have > 0 ? 'part' : '' };
    });
}
/** The season ticked at first: the first one that is neither there nor asked for, never the specials. */
export const firstOpen = (l: SeasonPick[]): number[] => l.filter((s) => s.number > 0 && s.mark !== 'have' && s.mark !== 'asked').slice(0, 1).map((s) => s.number);
/** Everything there is of a title is on the server. */
export const allThere = (d: DiscoverDetail): boolean => d.inLibrary && !d.only4k && (d.card.kind === 'movie' || seasonPicks(d).every((s) => s.number === 0 || s.mark === 'have'));

export const seasonName = (n: number): string => (n > 0 ? t('Staffel {n}', { n }) : t('Specials'));
export const episodesText = (n: number): string => (n === 1 ? t('{n} Folge', { n }) : t('{n} Folgen', { n }));
/** The deed on a button. The page has the same German word (its key), in English it is another. */
export const askNow = (): string => (lang === 'de' ? 'Anfragen' : 'Request');
/** "Anfragen", "Staffel 2 anfragen", "3 Staffeln anfragen". */
export const askWord = (picked: number[]): string => (picked.length === 0 ? askNow() : picked.length > 1 ? t('{n} Staffeln anfragen', { n: picked.length }) : picked[0] > 0 ? t('Staffel {n} anfragen', { n: picked[0] }) : t('Specials anfragen'));
export const flipIn = (l: number[], n: number): number[] => (l.includes(n) ? l.filter((x) => x !== n) : [...l, n].sort((a, b) => a - b));

/** "Serie · Staffel 3 und 4" / "Film · 2020". */
export function requestSub(r: RequestRow): string {
  const kind = r.kind === 'tv' ? t('Serie') : t('Film');
  if (r.kind === 'tv' && r.seasons.length > 0) {
    const n = r.seasons.map((s) => s.season).sort((a, b) => a - b);
    const list = n.length > 1 ? `${n.slice(0, -1).join(', ')} ${t('und')} ${n[n.length - 1]}` : String(n[0]);
    return `${kind} · ${t('Staffel')} ${list}`;
  }
  return [kind, r.year].filter(Boolean).join(' · ');
}

/** The longest decline reason the server keeps. */
export const REASON_MAX = 300;

/** What goes to the server as a decline reason: trimmed, at most 300 characters, nothing when empty. */
export function cleanReason(raw: string): string | undefined {
  const r = Array.from(raw.trim()).slice(0, REASON_MAX).join('').trim();
  return r === '' ? undefined : r;
}

/** The reason a manager gave, shown to the person who asked. Only a declined request has one (a failed one carries a technical error). */
export function declineNote(r: Pick<RequestRow, 'state' | 'error'>): string {
  return r.state === 'declined' ? (r.error ?? '').trim() : '';
}

/** Why a request is not on its way. The server puts the name of the service and its own words into some of these sentences (engine-requests, `dispatch`). */
export function sendNote(error: string | null | undefined): string {
  const e = (error ?? '').trim();
  let m = /^(.+) ist (gerade )?nicht erreichbar\. Es wird später noch mal versucht\.(?: \((.*?)\)?)?$/s.exec(e);
  if (m) return t('{name} ist gerade nicht erreichbar. Es wird später noch mal versucht.', { name: m[1] }) + (m[3] ? ` (${m[3]})` : '');
  m = /^(.+) antwortet mit Fehler (\d+)\. Es wird später noch mal versucht\.(?: \((.*?)\)?)?$/s.exec(e);
  if (m) return t('{name} antwortet mit Fehler {code}. Es wird später noch mal versucht.', { name: m[1], code: m[2] }) + (m[3] ? ` (${m[3]})` : '');
  m = /^(.+) hat die Anfrage abgelehnt \(Fehler (\d+)\): (.*)$/s.exec(e);
  if (m) return `${t('{name} hat die Anfrage abgelehnt (Fehler {code}):', { name: m[1], code: m[2] })} ${m[3]}`;
  // With or without the service's own words (engine-requests, `stuck.rs`).
  m = /^(Der Download hakt|Der Download ist fehlgeschlagen): (.*)$/s.exec(e);
  if (m) return `${t(`${m[1]}.`).slice(0, -1)}: ${m[2]}`;
  // With the reason behind it, when Radarr gave one.
  if (e.startsWith(`${NOTHING_FOUND} `)) {
    const why = e.slice(NOTHING_FOUND.length + 1);
    m = /^Radarr sagt: (.*)$/s.exec(why);
    return `${t(NOTHING_FOUND)} ${m ? t('Radarr sagt: {why}', { why: m[1] }) : t(why)}`;
  }
  return t(e);
}

const NOTHING_FOUND = 'Die Suche hat nichts Passendes gefunden.';
/** Radarr or Sonarr looked and took nothing (engine-requests, `NOTHING_FOUND` in `stuck.rs`): nothing is under way, a manager may search again. */
export const foundNothing = (r: Pick<RequestRow, 'state' | 'error'> | null | undefined): boolean => r?.state === 'processing' && (r.error ?? '').startsWith(NOTHING_FOUND);

/** The requester may withdraw only what nobody acted on (waiting) or what was declined; the server enforces the same. */
export const canWithdraw = (r: Pick<RequestRow, 'state'>): boolean => r.state === 'pending' || r.state === 'declined';
/** A manager may let through, decline or edit only what is still waiting. */
export const isWaiting = (r: Pick<RequestRow, 'state'>): boolean => r.state === 'pending';

/** The fields of a manager's edit that differ from the request; `null` when nothing changed. */
export function editBody(r: Pick<RequestRow, 'kind' | 'seasons' | 'profileId' | 'rootFolder'>, draft: { seasons: number[]; profileId: number | null; rootFolder: string | null }): RequestEdit | null {
  const body: RequestEdit = {};
  if (r.kind === 'tv') {
    const was = r.seasons.map((s) => s.season).sort((a, b) => a - b);
    const now = [...draft.seasons].sort((a, b) => a - b);
    if (was.length !== now.length || was.some((n, i) => n !== now[i])) body.seasons = now;
  }
  if (draft.profileId !== null && draft.profileId !== (r.profileId ?? null)) body.profileId = draft.profileId;
  if (draft.rootFolder !== null && draft.rootFolder !== (r.rootFolder ?? null)) body.rootFolder = draft.rootFolder;
  return Object.keys(body).length === 0 ? null : body;
}

/** A wait in words: "gleich", "5 Min.", "3 Std.", "2 Tagen". Rounds up, so the person never tries too early. */
export function waitWords(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return t('gleich');
  if (seconds < 3600) return t('{n} Min.', { n: Math.max(1, Math.ceil(seconds / 60)) });
  if (seconds < 86_400) return t('{n} Std.', { n: Math.ceil(seconds / 3600) });
  return t('{n} Tagen', { n: Math.ceil(seconds / 86_400) });
}

/** The shape of a failed call this file needs (an `ApiError` fits). */
export interface CallFailure { kind?: string; code?: string; retryAfter?: number }

/** What a person reads when asking failed: the limit (and when it frees up), a blocked title, no connection, or the plain "did not work". */
export function askError(e: unknown): string {
  const f = (e ?? {}) as CallFailure;
  if (f.code === 'request_quota_exceeded') {
    return f.retryAfter && f.retryAfter > 0
      ? t('Dein Limit für Anfragen ist erreicht. In {when} geht es wieder.', { when: waitWords(f.retryAfter) })
      : t('Dein Limit für Anfragen ist erreicht.');
  }
  if (f.code === 'request_blocked') return t('Diesen Titel kann man nicht anfragen.');
  // A plain 429 (too many calls in a short time) is not the quota: only the error code tells them apart.
  if (f.code === 'rate_limited') return t('Zu viele Versuche. Warte kurz und versuch es noch mal.');
  if (f.kind === 'offline') return t('Keine Verbindung. Versuch es gleich noch mal.');
  return t('Das hat nicht geklappt. Versuch es noch mal.');
}

/** One Radarr/Sonarr connection as the managers' list shows it. */
export interface ArrChoice {
  id: string; kind: 'radarr' | 'sonarr'; name: string; is4k: boolean; isDefault: boolean; reachable: boolean;
  profiles: { id: number; name: string }[]; rootFolders: { id: number; path: string }[]; tags: { id: number; name: string }[];
  languageProfiles: { id: number; name: string }[];
  standardProfileId?: number; standardRootFolder?: string; standardLanguageProfileId?: number;
}

/** The servers a request may go to: same kind (movie = Radarr, show = Sonarr) and same quality (4K or not), reachable, default first. */
export function serversFor<T extends ArrChoice>(r: Pick<RequestRow, 'kind' | 'is4k'>, all: T[]): T[] {
  const kind = r.kind === 'tv' ? 'sonarr' : 'radarr';
  return all.filter((x) => x.kind === kind && x.is4k === (r.is4k ?? false) && x.reachable).sort((a, b) => Number(b.isDefault) - Number(a.isDefault));
}

/** "Standard (HD-1080p)": what goes out at this connection when nobody chooses, by its name (the server says which); plain "Standard" when it cannot be known. */
export function standardWords(s: ArrChoice | null | undefined): { profile: string; root: string; language: string } {
  const word = (name?: string) => (name ? `${t('Standard')} (${name})` : t('Standard'));
  const of = (l: { id: number; name: string }[] | undefined, id?: number) => word(l?.find((p) => p.id === id)?.name);
  return { profile: of(s?.profiles, s?.standardProfileId), root: word(s?.standardRootFolder), language: of(s?.languageProfiles, s?.standardLanguageProfileId) };
}

/** What "Freigeben mit …" sends: only what was chosen. The server is always named; seasons only for a show. */
export function approveBody(r: Pick<RequestRow, 'kind'>, d: { server: string | null; profile: number | null; root: string | null; tags: number[]; seasons: number[]; languageProfile: number | null }): ApproveChoices {
  const b: ApproveChoices = {};
  if (d.server) b.server = d.server;
  if (d.profile !== null) b.profile = d.profile;
  if (d.root) b.root = d.root;
  if (d.tags.length > 0) b.tags = [...d.tags].sort((x, y) => x - y);
  if (r.kind === 'tv' && d.seasons.length > 0) b.seasons = [...d.seasons].sort((x, y) => x - y);
  if (d.languageProfile !== null) b.languageProfile = d.languageProfile;
  return b;
}

/** A limit field as text: empty = no limit (`null`), a whole number 0 to 100000, anything else `undefined` (wrong). */
export function parseLimit(s: string): number | null | undefined {
  const v = s.trim();
  if (v === '') return null;
  if (!/^\d+$/.test(v)) return undefined;
  const n = Number(v);
  return n <= 100_000 ? n : undefined;
}
export const limitText = (n: number | null | undefined): string => (n == null ? '' : String(n));

/** The four auto-approve switches in the order the page shows them. */
export const AUTO_SWITCHES = [
  { id: 'movie', label: 'Filme' },
  { id: 'tv', label: 'Serien' },
  { id: 'movie4k', label: 'Filme in 4K' },
  { id: 'tv4k', label: 'Serien in 4K' }
] as const;

/** Blocklist rows: titles A to Z, so a long list stays findable. */
export function sortedBlocks<T extends { title: string }>(list: T[]): T[] {
  return [...list].sort((a, b) => a.title.localeCompare(b.title, 'de'));
}

/** Whether a search card is on the blocklist already (same kind and TMDB id). */
export const isBlocked = (c: { kind: string; tmdbId: number }, list: { kind: string; tmdbId?: number | null }[]): boolean => list.some((b) => b.kind === c.kind && b.tmdbId === c.tmdbId);

/** The seasons the delete sheet sends: none (= everything) when all or no season is ticked, else the ticked ones. */
export function removeSeasons(all: number[], picked: number[]): number[] | undefined {
  const keep = picked.filter((n) => all.includes(n));
  return keep.length === 0 || keep.length === all.length ? undefined : [...keep].sort((a, b) => a - b);
}

/** What a delete did. `deleted`: whether Radarr or Sonarr deleted files (false: the request was never sent there), left out when nobody asked for that. */
export function deletedText(r: { requestRemoved: boolean; deleted?: boolean }): string {
  if (r.requestRemoved) return r.deleted === undefined ? t('Anfrage gelöscht') : r.deleted ? t('Anfrage und Dateien gelöscht') : t('Anfrage gelöscht, die Dateien bleiben liegen');
  return r.deleted ? t('Staffel gelöscht') : t('Staffel nicht mehr angefragt, die Dateien bleiben liegen');
}

/** A title outside the library that nobody asked for yet can be put on the Merkliste (film or series). */
export const canKeep = (c: Pick<DiscoverCard, 'inLibrary' | 'request'>): boolean => !c.inLibrary && !c.request;

/** Local taps over what the engine said: `undefined` = untouched, `null` = taken off again. */
export type KeptMap = Record<string, KeepNote | null | undefined>;
export const keptKey = (c: Pick<DiscoverCard, 'kind' | 'tmdbId'>): string => `${c.kind}${c.tmdbId}`;
/** Is the title on the person's Merkliste: a tap in this view wins, else what the engine sent with the card. */
export function isKept(c: Pick<DiscoverCard, 'kind' | 'tmdbId' | 'onWatchlist'>, kept: KeptMap): boolean {
  const k = kept[keptKey(c)];
  return k === undefined ? !!c.onWatchlist : k !== null;
}

/** What a "Merken" ended in: plain saved, or what the auto-request from the Merkliste made of it. */
export type KeepNote = 'saved' | Exclude<AutoResult, 'off'>;
export const keepNote = (r: AutoResult): KeepNote => (r === 'off' ? 'saved' : r);

/** The line under the button after "Merken". */
export function keptText(k: KeepNote): string {
  switch (k) {
    case 'requested':
      return t('Gemerkt und von der Merkliste angefragt.');
    case 'saved':
      return t('Gemerkt.');
    case 'blocked':
      return t('Gemerkt. Diesen Titel kann man nicht anfragen.');
    case 'limit':
      return t('Gemerkt. Dein Limit für Anfragen ist erreicht.');
    case 'busy':
      return t('Gemerkt. Anfragen geht gerade nicht, versuch es gleich noch mal.');
    default:
      return t('Gemerkt. Das Anfragen hat nicht geklappt.');
  }
}
