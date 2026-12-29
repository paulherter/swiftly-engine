// The rules of a move from an old server: what is kept over a reload, and when the server is through with it.
import { ApiError } from '../api/core';
import type { ImportReport, LibrariesReport, PathMap, SeerrReport } from '../api/import';
import { errorText } from '../api/error-text';
import { t } from '../i18n';
import { errorText as fileError } from './flow';
import { hasWork, moveErrorText } from './seerrMove';

export const FROM = { jellyfin: 'Jellyfin', emby: 'Emby', plex: 'Plex', seerr: 'Seerr' } as const;
export type From = keyof typeof FROM;
export const isFrom = (x: string | undefined): x is From => x !== undefined && Object.hasOwn(FROM, x);
/** The port each of them listens on by default, for the example address. */
export const PORT: Record<From, number> = { jellyfin: 8096, emby: 8096, plex: 32400, seerr: 5055 };

/** form → search → found → take (libraries) → scan (their titles) → run (people and what they watched) → done; `stuck` = a step failed. */
export type Phase = 'form' | 'search' | 'found' | 'take' | 'scan' | 'run' | 'done' | 'stuck';
export type Step = 'take' | 'scan' | 'run';

/** What a reload brings back. The key is never among it: the page asks for it again. */
export interface Kept {
  phase: Step | 'done';
  url: string;
  file: string;
  images: string;
  /** Seerr with the connection the server has saved */
  saved: boolean;
  without: string[];
  maps: PathMap[];
  left?: string[];
  report?: ImportReport;
  seerr?: SeerrReport;
}
export function readKept(raw: string | null): Kept | null {
  try {
    const k = JSON.parse(raw ?? 'null') as Kept | null;
    return k && ['take', 'scan', 'run', 'done'].includes(k.phase) ? k : null;
  } catch {
    return null;
  }
}

/** Libraries that would still come over: after the server took them this is false. */
export const stillToTake = (p: LibrariesReport, without: string[]) => p.libraries.some((l) => (l.action === 'create' || l.action === 'adopt') && !without.includes(l.source));
/** A look after the real run finds nothing left: the server is through with it. */
export const isThrough = (r: ImportReport) => r.users.created === 0 && r.data.created === 0;
export const seerrThrough = (r: SeerrReport) => !hasWork(r);

/** Why the old server was not found, short enough for the row it was asked on. */
export function whyNot(e: unknown, from: From, file: boolean): string {
  if (e instanceof ApiError && e.kind === 'server' && (e.code === 'invalid' || e.code === 'invalid_request')) {
    if (file) return t(fileError(e));
    if (/refused|api key|token/i.test(e.message)) return from === 'plex' ? t('Token passt nicht') : t('Schlüssel passt nicht');
    if (/premiere/i.test(e.message)) return t('Braucht Emby Premiere');
    return t('Antwortet nicht');
  }
  return errorText(e);
}
export const whyStuck = (e: unknown, from: From, file: boolean): string =>
  from === 'seerr' ? moveErrorText(e) : e instanceof ApiError && e.kind === 'server' && e.code.startsWith('invalid') ? whyNot(e, from, file) : errorText(e);

/** The server began to read the libraries once more: nothing was moved, and it takes the people when that is through. */
export const readsAgain = (e: unknown): boolean => e instanceof ApiError && e.status === 429 && e.code === 'rate_limited';
