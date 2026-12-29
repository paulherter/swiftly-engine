// Problem reports ("Probleme"): the rules the item sheet and the list share. The server decides who may
// do what (`perm` bits of GET /requests/rights); the web only hides what would be refused.
import { t } from './i18n';
import { errorText } from './api/error-text';

export type IssueType = 'video' | 'audio' | 'subtitles' | 'other';
export type IssueStatus = 'open' | 'resolved';
export const ISSUE_TYPES: IssueType[] = ['video', 'audio', 'subtitles', 'other'];
/** The longest text the server keeps. */
export const ISSUE_MAX = 4000;

/** The `perm` bits of the request rights that concern issues (Seerr's values). */
export const PERM_MANAGE_ISSUES = 1_048_576;
export const PERM_VIEW_ISSUES = 2_097_152;
export const PERM_CREATE_ISSUES = 4_194_304;

export interface IssueComment { id: string; userId: string; userName: string; hasAvatar?: boolean; message: string; createdAt: number; updatedAt: number }
export interface Issue {
  id: string; kind: 'movie' | 'tv'; tmdbId: number; title: string; poster?: string | null; type: IssueType; status: IssueStatus;
  season: number; episode: number; userId: string; userName: string; createdAt: number; updatedAt: number; comments: IssueComment[];
}
export interface IssueAccess { create: boolean; view: boolean; manage: boolean }

/** What the caller may do with issues, from the `perm` number (a manager may do everything). */
export function issueAccess(perm: number | undefined): IssueAccess {
  const p = perm ?? 0;
  const manage = (p & PERM_MANAGE_ISSUES) !== 0;
  return { manage, create: manage || (p & PERM_CREATE_ISSUES) !== 0, view: manage || (p & PERM_VIEW_ISSUES) !== 0 };
}

/** Whether the issue pages have anything to show this person. */
export const issuesAny = (a: IssueAccess) => a.create || a.view || a.manage;

export function typeLabel(x: IssueType): string {
  switch (x) {
    case 'video':
      return t('Bild');
    case 'audio':
      return t('Ton');
    case 'subtitles':
      return t('Untertitel');
    case 'other':
      return t('Sonstiges');
  }
}

export const statusLabel = (s: IssueStatus) => (s === 'open' ? t('Offen') : t('Erledigt'));

/** "Ton · Staffel 2, Folge 5" / "Bild". */
export function issueSub(i: Pick<Issue, 'type' | 'season' | 'episode'>): string {
  const where = i.season > 0 ? (i.episode > 0 ? t('Staffel {s}, Folge {e}', { s: i.season, e: i.episode }) : t('Staffel {s}', { s: i.season })) : '';
  return [typeLabel(i.type), where].filter(Boolean).join(' · ');
}

/** The text as sent: trimmed; null when empty or too long. */
export function cleanMessage(raw: string): string | null {
  const m = raw.trim();
  return m === '' || Array.from(m).length > ISSUE_MAX ? null : m;
}

/** The body of `POST /requests/issues`; a movie never carries a season, an episode needs its season. */
export function reportBody(kind: 'movie' | 'tv', tmdbId: number, type: IssueType, message: string, season = 0, episode = 0) {
  const tv = kind === 'tv';
  const s = tv && Number.isFinite(season) ? Math.max(0, Math.floor(season)) : 0;
  const e = s > 0 && Number.isFinite(episode) ? Math.max(0, Math.floor(episode)) : 0;
  return { kind, tmdbId, type, message, season: s, episode: e };
}

/** The TMDB number a title carries in its provider ids, if any. */
export function tmdbOf(ids: Record<string, string> | undefined): number | null {
  const n = Number(ids?.Tmdb ?? ids?.tmdb);
  return Number.isInteger(n) && n > 0 ? n : null;
}

/** Resolve and reopen: a manager, or the person who reported it. */
export const canSetStatus = (i: Pick<Issue, 'userId'>, me: string, a: IssueAccess) => a.manage || (a.create && i.userId === me);
/** Comment: the same people as for the status (a viewer who is not the reporter may only read). */
export const canComment = canSetStatus;
/** Delete: a manager, or the reporter while nobody else has written. */
export const canDelete = (i: Pick<Issue, 'userId' | 'comments'>, me: string, a: IssueAccess) =>
  a.manage || (a.create && i.userId === me && i.comments.every((c) => c.userId === me));

/** Open ones first, then by last change, newest on top. */
export function sortIssues(list: Issue[]): Issue[] {
  return [...list].sort((a, b) => (a.status === b.status ? b.updatedAt - a.updatedAt : a.status === 'open' ? -1 : 1));
}

/** Words for a failed call on the issue screens (a title the engine cannot look up is told apart). */
export function issueError(e: unknown): string {
  const f = (e ?? {}) as { kind?: string; status?: number; code?: string };
  if (f.code === 'external_failed') return t('Der Titel konnte gerade nicht geprüft werden. Versuch es gleich noch mal.');
  return errorText(e);
}
