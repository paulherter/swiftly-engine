// The import screen as one state machine. The form text (paths) lives in the component; everything that
// changes what is on screen is in `ImportState`.
import { ApiError } from '../api/core';
import { lang } from '../i18n';
import type { ImportReport, LibrariesReport, OldLibrary, PathMap } from '../api/import';

export type Phase = 'check' | 'run';
export type ImportState =
  | { kind: 'idle' }
  | { kind: 'checking' }
  /** The old libraries, before the people: `taking` creates them, `scanning` waits until their titles are there. */
  | { kind: 'libraries'; plan: LibrariesReport }
  | { kind: 'taking'; plan: LibrariesReport }
  | { kind: 'scanning' }
  | { kind: 'preview'; report: ImportReport }
  | { kind: 'running'; report: ImportReport }
  | { kind: 'done'; report: ImportReport }
  | { kind: 'failed'; phase: Phase; message: string; report?: ImportReport }
  | { kind: 'offline'; phase: Phase; report?: ImportReport };

export type Event =
  | { type: 'check' }
  | { type: 'libraries'; plan: LibrariesReport }
  | { type: 'take' }
  | { type: 'taken' }
  | { type: 'waiting' }
  | { type: 'people' }
  | { type: 'previewed'; report: ImportReport }
  | { type: 'start' }
  | { type: 'finished'; report: ImportReport }
  /** `message`: what to say instead of the words about a file. */
  | { type: 'error'; error: unknown; message?: string }
  | { type: 'retry' }
  | { type: 'back' };

/** Only the legal moves; anything else keeps the state, so a double click can not start two runs. */
export function reduce(s: ImportState, e: Event): ImportState {
  switch (e.type) {
    case 'check':
      return s.kind === 'idle' || s.kind === 'failed' || s.kind === 'offline' || s.kind === 'preview' || s.kind === 'libraries' ? { kind: 'checking' } : s;
    case 'libraries':
      return s.kind === 'checking' ? { kind: 'libraries', plan: e.plan } : s;
    case 'take':
      return s.kind === 'libraries' ? { kind: 'taking', plan: s.plan } : s;
    case 'taken':
      return s.kind === 'taking' ? { kind: 'scanning' } : s;
    case 'waiting':
      return s.kind === 'checking' ? { kind: 'scanning' } : s;
    case 'people':
      return s.kind === 'libraries' || s.kind === 'scanning' ? { kind: 'checking' } : s;
    case 'previewed':
      return s.kind === 'checking' ? { kind: 'preview', report: e.report } : s;
    case 'start':
      return s.kind === 'preview' ? { kind: 'running', report: s.report } : s;
    case 'finished':
      return s.kind === 'running' ? { kind: 'done', report: e.report } : s;
    case 'error': {
      if (s.kind !== 'checking' && s.kind !== 'taking' && s.kind !== 'scanning' && s.kind !== 'running') return s;
      // Starting again is harmless: what is taken over already is only read again.
      const phase: Phase = s.kind === 'running' ? 'run' : 'check';
      const report = s.kind === 'running' ? s.report : undefined;
      if (e.error instanceof ApiError && e.error.kind === 'offline') return { kind: 'offline', phase, report };
      return { kind: 'failed', phase, message: e.message ?? errorText(e.error), report };
    }
    case 'retry':
      if (s.kind !== 'failed' && s.kind !== 'offline') return s;
      return s.phase === 'run' && s.report ? { kind: 'running', report: s.report } : { kind: 'checking' };
    case 'back':
      return s.kind === 'running' || s.kind === 'checking' || s.kind === 'taking' ? s : { kind: 'idle' };
  }
}

/** A plain German line for what the server said. The server's own text only when it is about the file. */
export function errorText(err: unknown): string {
  if (err instanceof ApiError) {
    if (err.kind === 'unauthorized') return 'Melde dich noch mal an.';
    if (err.code === 'not_found') return 'Dieser Server kann noch nicht von Jellyfin umziehen.';
    if (err.code === 'forbidden') return 'Dafür brauchst du ein Admin-Konto.';
    if (err.code === 'invalid_request' || err.code === 'invalid') {
      return /10\.|version|schema/i.test(err.message)
        ? 'Diese Jellyfin-Version ist zu alt. Nimm die Datei von Jellyfin 10.11 oder neuer.'
        : 'Die Datei wurde nicht gefunden oder liegt nicht im Ordner import.';
    }
    if (err.code === 'overloaded' || err.code === 'rate_limited') return 'Der Server ist gerade ausgelastet. Gleich noch mal versuchen.';
  }
  return 'Der Umzug hat nicht geklappt. Deine Jellyfin-Daten sind unverändert.';
}

export const matchedPercent = (r: ImportReport): number => {
  const k = Object.values(r.items);
  const t = k.reduce((a, x) => a + x.total, 0);
  const m = k.reduce((a, x) => a + x.by_provider + x.by_path + x.by_name + x.by_structure, 0);
  return t === 0 ? 100 : Math.floor((m * 1000) / t) / 10;
};
/** `matchedPercent` as a person reads it: comma in German, like `ratingText` in detail-rules.ts. */
export const matchedText = (r: ImportReport): string => String(matchedPercent(r)).replace('.', lang === 'de' ? ',' : '.');
/** Some titles did not match: the result is "partial", not "all good". */
export const isPartial = (r: ImportReport) => r.unmatched_total > 0;
/** Real titles are missing, not only what is in a collection or playlist or an artist: titles find their history when they turn up. */
export const titlesMissing = (r: ImportReport) => r.unmatched.some((u) => !['collection', 'playlist', 'artist'].includes(u.kind));
/** Unmatched items that carry watch data matter most: they are listed first. */
export const unmatchedSorted = (r: ImportReport) => [...r.unmatched].sort((a, b) => Number(b.has_watch_data) - Number(a.has_watch_data) || a.name.localeCompare(b.name));
/** The server's import folder, shown in the UI as the place to copy files to. */
export const IMPORT_DIR = '/config/import';
/** Where the old server's own folder can be mounted read-only. */
export const MOUNT_DIR = '/import';
/** `found`: what the server named itself is right wherever it lies (without a container the folder has another name). */
export const looksLikeImportPath = (p: string, found: readonly string[] = []) => found.includes(p.trim()) || [IMPORT_DIR, MOUNT_DIR].some((d) => p.trim().startsWith(d + '/')) && !p.includes('..');

/** Something to show or to do; otherwise the people come right away. */
export const worthShowing = (p: LibrariesReport) => p.leftOut.length > 0 || p.libraries.some((l) => l.action !== 'keep');
export const canTake = (p: LibrariesReport) => p.leftOut.length > 0 || p.libraries.some((l) => l.action === 'create' || l.action === 'adopt');
/** The person can leave these out: they would come over, or were left out just now. */
export const canLeaveOut = (l: OldLibrary) => l.action !== 'skip' || l.reason === 'deselected';
/** Folders of the old server that are not found here: the person names them. */
export const missingRoots = (p: LibrariesReport): string[] => [...new Set(p.libraries.filter((l) => l.reason !== 'deselected').flatMap((l) => l.roots.filter((r) => !r.to).map((r) => r.from)))];
/** What the server found or was told, for the titles: old folder -> folder here. */
export const mapsOf = (p: LibrariesReport): PathMap[] =>
  p.libraries.flatMap((l) => l.roots).flatMap((r) => (r.to && r.to !== r.from ? [{ from: r.from, to: r.to }] : [])).slice(0, 32);
/** The folders typed in by hand; an empty field says nothing. */
export const typedMaps = (typed: Record<string, string>): PathMap[] =>
  Object.entries(typed).map(([from, to]) => ({ from, to: to.trim() })).filter((m) => m.to !== '').slice(0, 32);
