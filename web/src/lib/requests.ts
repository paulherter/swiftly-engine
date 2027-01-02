import type { DiscoverCard, DiscoverDetail, NotOut, RequestRights, RequestRow, RequestStateName } from './api/types';
import { percent } from './format';
import { lang, t } from './i18n';
import { ALREADY_REQUESTED } from './api/error-text';
import type { ApproveChoices, AutoResult, RequestEdit } from './api/requests';

/** Words and tone of a request's state (as in the design: orange waits, accent runs, red failed). */
export type Tone = 'wait' | 'run' | 'ok' | 'bad';
export type Mark = { text: string; tone: Tone };
export type Standing = { state: RequestStateName; progress?: number | null; error?: string | null; /** the percent is of something else in the request, too */ shared?: boolean; /** nothing of it is out yet */ notOut?: NotOut | null; /** when it was last searched for (Unix ms) */ searchedAt?: number; /** an administrator said that is all of it */ completed?: boolean };

/** Where a request stands, in the words of Swiftly Player: the short one on a tile and beside a name, the long one where there is room
 * for a line. An approved request with a note was not taken by Radarr or Sonarr yet (`dispatch` in engine-requests keeps the reason
 * there): nobody searches, it waits. */
function words(r: Standing): { short: string; long: string; tone: Tone } {
  if (isAhead(r)) return { short: r.notOut!.on ? t('ab {day}', { day: dayText(r.notOut!.on, true) }) : t('noch nicht raus'), long: outWord(r.notOut!), tone: 'wait' };
  switch (r.state) {
    case 'pending':
      return { short: t('wartet'), long: t('Wartet auf Freigabe'), tone: 'wait' };
    case 'approved':
      return r.error ? { short: t('wartet'), long: t('Wartet'), tone: 'wait' } : { short: t('wird gesucht'), long: t('Wird gesucht'), tone: 'run' };
    case 'processing': {
      if (foundNothing(r)) return { short: t('nichts gefunden'), long: t('Nichts gefunden'), tone: 'wait' };
      const n = r.progress ? Math.round(r.progress) : 0;
      if (n && r.shared) return { short: t('angefragt'), long: t('Angefragt'), tone: 'run' };
      return n ? { short: percent(n), long: t('Wird geholt · {n} %', { n }), tone: 'run' } : { short: t('wird gesucht'), long: t('Wird gesucht'), tone: 'run' };
    }
    case 'partially_available':
      return { short: t('teilweise'), long: t('Teilweise da'), tone: 'run' };
    case 'available':
      if (r.completed) return { short: t('vollständig'), long: t('Vollständig'), tone: 'ok' };
      return { short: t('da'), long: t('Auf deinem Server'), tone: 'ok' };
    case 'declined':
      return { short: t('abgelehnt'), long: t('Abgelehnt'), tone: 'bad' };
    case 'failed':
      return { short: t('fehlgeschlagen'), long: t('Holen fehlgeschlagen'), tone: 'bad' };
  }
}
/** Asked for, handed on, and only the day it comes out is missing: nobody searches yet. */
export const isAhead = (r: Standing): boolean => !!r.notOut && ((r.state === 'approved' && !r.error) || (r.state === 'processing' && !r.progress));
/** `2027-03-04` as a day; `tight`: with a short month, and the year only when it is another one. */
export function dayText(iso: string, tight = false): string {
  const d = new Date(`${iso}T00:00`);
  return d.toLocaleDateString(lang, { day: 'numeric', month: tight ? 'short' : 'long', year: tight && d.getFullYear() === new Date().getFullYear() ? undefined : 'numeric' });
}
/** "Erscheint am 4. März 2027". */
export const outWord = (o: NotOut): string => (o.on ? t('Erscheint am {day}', { day: dayText(o.on) }) : t('Noch nicht erschienen'));
/** A search that goes on for a day or longer says when it last ran: "Vor 3 Tagen gesucht". Empty before that, and for all else. */
export function searchedWord(r: Pick<Standing, 'searchedAt' | 'notOut'>, now = Date.now()): string {
  if (!r.searchedAt || r.notOut || now - r.searchedAt < 86_400_000) return '';
  const days = Math.floor((now - r.searchedAt) / 86_400_000);
  return days === 1 ? t('Gestern gesucht') : t('Vor {n} Tagen gesucht', { n: days });
}
/** What is left of a limit, where one asks. Nothing without one. */
export function leftWord(rights: Pick<RequestRights, 'left'> | null | undefined, kind: 'movie' | 'tv'): string {
  const l = rights?.left;
  if (kind === 'tv' && l?.seasons !== undefined) return l.series === 0 ? leftOf(0) : l.seasons === 1 ? t('Noch 1 Staffel frei') : l.seasons ? t('Noch {n} Staffeln frei', { n: l.seasons }) : leftOf(0);
  return leftOf(kind === 'tv' ? l?.series : l?.movies);
}
export const leftOf = (n: number | undefined): string => (n === undefined ? '' : n === 0 ? t('Dein Limit ist erreicht') : n === 1 ? t('Noch 1 Anfrage frei') : t('Noch {n} Anfragen frei', { n }));
/** The short word. */
export const markOf = (r: Standing): Mark => (({ short, tone }) => ({ text: short, tone }))(words(r));
/** The long word. */
export const stateLabel = (r: Standing): Mark => (({ long, tone }) => ({ text: long, tone }))(words(r));
/** The line where the button of a title would be says it already: it is not said a second time above. A manager has the buttons there. */
export const saysItself = (state: RequestStateName | null, r: Pick<RequestRow, 'state' | 'error'> | null, manage: boolean): boolean =>
  (state === 'pending' || state === 'approved' || state === 'processing') && !(manage && r && (state === 'pending' || foundNothing(r)));
export const TONES: Record<Tone, string> = { wait: 'var(--color-status-warning)', run: 'var(--color-accent-base)', ok: 'var(--color-accent-base)', bad: 'var(--color-status-error)' };

/** Here, whole or in part: a request, or a season of one. */
export const isHere = (state?: string): boolean => state === 'available' || state === 'partially_available';

/** The colour (degrees) of a title without a picture: always the same one for the same title. */
export const hueOf = (tmdbId: number): number => (tmdbId * 137) % 360;

/** What the page of a title shows of its requests: the one a link names, else the one that waits, else the newest that is alive, else the newest. */
export function pickRequest(all: RequestRow[], c: Pick<DiscoverCard, 'kind' | 'tmdbId'>, id = ''): RequestRow | null {
  const l = all.filter((r) => r.kind === c.kind && r.tmdbId === c.tmdbId).sort((a, b) => b.createdAt - a.createdAt);
  const dead = (r: RequestRow) => r.state === 'declined' || r.state === 'failed';
  return l.find((r) => r.id === id) ?? l.find(isWaiting) ?? l.find((r) => !dead(r)) ?? l[0] ?? null;
}

/** An old request whose title has left the server since: it no longer says anything, the title can be asked for again. */
export const isPast = (r: Pick<RequestRow, 'state' | 'completed'> | null, d: Pick<DiscoverDetail, 'inLibrary' | 'only4k' | 'request'>): boolean => r?.state === 'available' && !r.completed && (!d.inLibrary || !!d.only4k) && !d.request;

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
/** The admin's switch "no single seasons": a series is asked for as a whole, and nobody picks. The server holds everybody to it. */
export const wholeOnly = (d: Pick<DiscoverDetail, 'options'> | null | undefined): boolean => d?.options?.partialSeasons === false;
/** It can be asked for: neither all there nor asked for already. */
export const isOpen = (s: Pick<SeasonPick, 'mark'>): boolean => s.mark !== 'have' && s.mark !== 'asked';
/** The season ticked at first: the first one that is neither there nor asked for, never the specials. */
export const firstOpen = (l: SeasonPick[]): number[] => l.filter((s) => s.number > 0 && isOpen(s)).slice(0, 1).map((s) => s.number);
/** A request without a list of seasons is about the whole series. */
export const covers = (r: Pick<RequestRow, 'seasons'>, season: number): boolean => r.seasons.length === 0 || r.seasons.some((s) => s.season === season);
/** The seasons the library does not have, which this person can ask for or somebody asked for. Without a Sonarr nothing new can be fetched.
 *  Of a series that is not here those are all there are, whoever may ask for them. `landing`: came just now and stay until the library lists them. */
export const missingSeasons = (d: DiscoverDetail, own: number[], landing: number[] = []): SeasonPick[] =>
  own.length ? seasonPicks(d).filter((s) => !own.includes(s.number) && (landing.includes(s.number) || (s.mark !== 'have' && (s.mark === 'asked' || !d.waitsForService)))) : seasonPicks(d);
/** The bits of `rights.perm` that let somebody ask for a kind, in HD or in 4K (engine-domain, `can_request`). A Seerr sends none. */
const ASK = { movie: 32 | 262_144 | 1024 | 2048, tv: 32 | 524_288 | 1024 | 4096 };
/** May this person ask for a film, or for a series? */
export const mayAsk = (r: Pick<RequestRights, 'request' | 'manage' | 'perm'> | null, kind: 'movie' | 'tv'): boolean => !!r?.request && (r.perm === undefined || r.manage || (r.perm & (ASK[kind] | 2)) !== 0);
/** Where one season stands. A request that is through no longer says anything about a season that is not there: the server's word on it counts. */
export function seasonState(d: DiscoverDetail, r: RequestRow | null, season: number): RequestStateName | null {
  if (r && r.state !== 'available' && r.state !== 'partially_available') return r.state;
  if (seasonPicks(d).find((s) => s.number === season)?.mark !== 'asked') return null;
  return d.seasonStatus?.find((s) => s.season === season)?.status === 'pending' ? 'pending' : 'processing';
}
/** Whether a title, or one `season` of it, is still to come out: what the server says of the request, else the day in the catalogue. */
export function aheadOf(d: DiscoverDetail, r: Pick<RequestRow, 'notOut' | 'seasons'> | null, season?: number, now = Date.now()): NotOut | null {
  const said = season === undefined ? (r?.notOut ?? (r ? null : d.request?.notOut)) : r?.seasons.find((s) => s.season === season)?.notOut;
  const on = season !== undefined ? d.seasonStatus?.find((s) => s.season === season)?.airDate : d.card.kind === 'movie' ? d.card.releaseDate : undefined;
  return said ?? (on && new Date(`${on}T00:00`).getTime() > now ? { on } : null);
}
/** What one season says of its request, or the title as a `whole`. The engine counts the percent of all its seasons together: with more than one nobody knows which
 * is on its way, so none gets a number. */
export const seasonStanding = (state: RequestStateName, r: Pick<RequestRow, 'progress' | 'error' | 'seasons'> | null, whole = false, notOut: NotOut | null = null): Standing => ({ state, notOut, progress: r?.progress, error: r?.error, shared: !whole && isShared(r) });
/** The percent of this request is of several seasons together. */
export const isShared = (r: { seasons?: unknown[] } | null | undefined): boolean => (r?.seasons?.length ?? 0) > 1;
/** The seasons of a request that came since it was last seen; none for one that was not known before. */
export const cameSince = (was: Pick<RequestRow, 'seasons'> | undefined, now: Pick<RequestRow, 'seasons'>): number[] =>
  was ? now.seasons.filter((s) => isHere(s.state) && !isHere(was.seasons.find((x) => x.season === s.season)?.state)).map((s) => s.season) : [];
/** A season that is here in part says where the rest of it stands, one that is here whole where its 4K stands, as long as that is open. */
export function restComes(d: DiscoverDetail, r: RequestRow | null, season: number, named = ''): boolean {
  const mark = seasonPicks(d).find((s) => s.number === season)?.mark;
  return !!r && !!mark && (((mark !== 'have' || !!r.is4k) && isOpenRequest(r)) || isRead(r, named));
}
/** A link is about this declined request, of something that is here all the same: only there it can be read and removed. */
export const isRead = (r: Pick<RequestRow, 'id' | 'state'>, named: string): boolean => r.id === named && r.state === 'declined';
/** The word beside a missing season in the list: "wartet", "62 %", the day it comes out; nothing when it can simply be asked for. */
export function seasonMark(d: DiscoverDetail, r: RequestRow | null, season: number, now = Date.now()): string {
  const state = seasonState(d, r, season);
  const out = aheadOf(d, r, season, now);
  const day = out?.on ? dayText(out.on) : '';
  if (!state) return day;
  const st = seasonStanding(state, r, false, out);
  // The day it comes out stays when it was asked for.
  return day && (state === 'pending' || isAhead(st)) ? `${state === 'pending' ? t('wartet') : t('angefragt')} · ${day}` : markOf(st).text;
}
/** The own seasons with the missing ones between them, by number; the missing specials stand last. */
export function seasonRow<T extends { seasonNumber?: number }>(own: T[], missing: SeasonPick[]): (T | SeasonPick)[] {
  const all: (T | SeasonPick)[] = [...own];
  const no = (x: T | SeasonPick) => ('number' in x ? x.number : (x as T).seasonNumber) || Infinity;
  for (const m of missing) {
    const i = m.number ? all.findIndex((x) => no(x) > m.number && no(x) < Infinity) : -1;
    const last = all.findLastIndex((x) => no(x) < Infinity);
    all.splice(i >= 0 ? i : m.number ? last + 1 : all.length, 0, m);
  }
  return all;
}
/** Somebody still has to decide on it, fetch it or try again. */
export const isOpenRequest = (r: Pick<RequestRow, 'state'>): boolean => ['pending', 'approved', 'processing', 'failed'].includes(r.state);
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

/** "Film", "Serie in 4K": what somebody approves. */
export const kindWord = (r: Pick<RequestRow, 'kind' | 'is4k'>): string => (r.kind === 'tv' ? (r.is4k ? t('Serie in 4K') : t('Serie')) : r.is4k ? t('Film in 4K') : t('Film'));

/** What there is to say about a request beside its state: who asked, whether for 4K, which seasons, and why it does not go on. Pairs of a word before and the thing itself. */
export function requestWords(r: RequestRow, me: { id: string; name: string } | null | undefined): { by?: string; what?: string; seasons?: string; why?: string }[] {
  const by = r.userId && (r.userId === me?.id ? me.name : r.userName);
  const n = r.kind === 'tv' ? r.seasons.map((s) => s.season).sort((a, b) => a - b) : [];
  const why = r.state === 'declined' ? declineNote(r) : sendNote(r.error);
  return [by ? { by } : null, r.is4k ? { what: '4K' } : null, n.length ? { seasons: n.length === 1 ? seasonName(n[0]) : t('Staffeln {n}', { n: n.join(', ') }) } : null, why ? { why } : null].filter((x) => x !== null);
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

/** What the music service reports in English (engine-requests, `lidarr.rs`), as our own sentence; everything else stays as it is. */
export const ourWords = (e: string): string =>
  e === 'Lidarr does not know this album.' ? 'Lidarr kennt dieses Album nicht.' : e === 'Lidarr does not know this artist.' ? 'Lidarr kennt diesen Künstler nicht.' : e;

/** Why a request is not on its way. The server puts the name of the service and its own words into some of these sentences (engine-requests, `dispatch`). */
export function sendNote(error: string | null | undefined): string {
  const e = ourWords((error ?? '').trim());
  let m = /^(.+) ist (gerade )?nicht erreichbar\. Es wird später noch mal versucht\.(?: \((.*?)\)?)?$/s.exec(e);
  if (m) return t('{name} ist gerade nicht erreichbar. Es wird später noch mal versucht.', { name: m[1] }) + (m[3] ? ` (${m[3]})` : '');
  m = /^(.+) antwortet mit Fehler (\d+)\. Es wird später noch mal versucht\.(?: \((.*?)\)?)?$/s.exec(e);
  if (m) return t('{name} antwortet mit Fehler {code}. Es wird später noch mal versucht.', { name: m[1], code: m[2] }) + (m[3] ? ` (${m[3]})` : '');
  m = /^(.+) hat die Anfrage abgelehnt \(Fehler (\d+)\): (.*)$/s.exec(e);
  if (m) return `${t('{name} hat die Anfrage abgelehnt (Fehler {code}):', { name: m[1], code: m[2] })} ${m[3]}`;
  // With or without the service's own words (engine-requests, `stuck.rs`).
  m = /^(Der Download hakt|Der Download ist fehlgeschlagen): (.*)$/s.exec(e);
  if (m) return `${t(`${m[1]}.`).slice(0, -1)}: ${m[2]}`;
  // With the reason behind it, when Radarr or Sonarr gave one.
  if (e.startsWith(`${NOTHING_FOUND} `)) {
    const why = e.slice(NOTHING_FOUND.length + 1);
    m = /^(Radarr|Sonarr) sagt: (.*)$/s.exec(why);
    return `${t(NOTHING_FOUND)} ${m ? t(`${m[1]} sagt: {why}`, { why: m[2] }) : t(why)}`;
  }
  return t(e);
}

export const NOTHING_FOUND = 'Die Suche hat nichts Passendes gefunden.';
/** Radarr or Sonarr looked and took nothing (engine-requests, `NOTHING_FOUND` in `stuck.rs`): nothing is under way, a manager may search again. */
export const foundNothing = (r: Pick<RequestRow, 'state' | 'error'> | null | undefined): boolean => r?.state === 'processing' && (r.error ?? '').startsWith(NOTHING_FOUND);

/** An own request can be taken back as long as nothing of it is here; the server enforces the same. */
export const canWithdraw = (r: Pick<RequestRow, 'state'>): boolean => r.state !== 'partially_available' && r.state !== 'available';
/** What the question before that has to say: the seasons that go with it, and that the download is under way. */
export const withdrawNote = (r: Pick<RequestRow, 'kind' | 'seasons' | 'state' | 'progress' | 'error'>): string | undefined => {
  const n = r.kind === 'tv' && r.seasons.length > 1 ? r.seasons.map((s) => s.season).sort((a, b) => a - b) : [];
  return [n.length ? t('Staffeln {n}', { n: n.join(', ') }) : '', r.state === 'processing' && r.progress ? stateLabel(r).text : ''].filter(Boolean).join(' · ') || undefined;
};
const FETCHED: RequestStateName[] = ['processing', 'partially_available', 'available'];
/** What the question of a manager says before a request goes: an own one that is under way is called off, all others leave alone what was fetched. */
export const removeNote = (r: Parameters<typeof withdrawNote>[0], mine: boolean): string | undefined =>
  mine && canWithdraw(r) ? withdrawNote(r) : FETCHED.includes(r.state) ? t('Dateien bleiben liegen') : undefined;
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
export interface CallFailure { kind?: string; code?: string; retryAfter?: number; number?: string }

/** What a person reads when asking failed: the limit (and when it frees up), a blocked title, no connection, or the plain "did not work". */
export function askError(e: unknown): string {
  const f = (e ?? {}) as CallFailure;
  if (f.code === 'request_quota_exceeded') {
    return f.retryAfter && f.retryAfter > 0
      ? t('Dein Limit für Anfragen ist erreicht. In {when} geht es wieder.', { when: waitWords(f.retryAfter) })
      : t('Dein Limit für Anfragen ist erreicht.');
  }
  if (f.number === ALREADY_REQUESTED) return t('Das ist schon angefragt.');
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
