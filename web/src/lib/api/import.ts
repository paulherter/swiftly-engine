// Import from Jellyfin (admin) and the first-run steps after the account. All routes exist in the server
// (crates/engine-api-swiftly/src/setup.rs); scripts/mock-engine.mjs answers the same contract.
import { ApiError, call, callToTheEnd, writes } from './core';

export type FolderKind = 'movies' | 'shows' | 'mixed' | 'music' | 'books';
export interface DetectedFolder { path: string; name: string; kind: FolderKind; videoCount: number; readable: boolean; leftOut?: boolean }
export interface LibrarySpec { path: string; name: string; kind: FolderKind }
export interface MetadataChoice { language: string; country: string }
export interface DetectedImport { kind: 'jellyfin'; path: string; version: string; users: number; items: number }

/** What the importer reports (crates/engine-import/src/report.rs, serialised as snake_case). */
export interface KindMatch { total: number; by_provider: number; by_path: number; by_name: number; by_structure: number; unmatched: number }
export interface Unmatched { kind: string; name: string; year: number | null; has_watch_data: boolean }
/** What the old server kept somebody from and this one does not (`existing`: the account was here before). */
export type AccessLimit = 'libraries' | 'age' | 'unrated' | 'tags' | 'titles' | 'collections' | 'hours' | 'delete' | 'disabled' | 'playback' | 'download' | 'live_tv' | 'remote' | 'devices';
/** A person does not get one of their old libraries, some titles in it stay hidden (`hidden_titles`),
 *  titles they were kept from are not here (`hidden_missing`: when they come later nothing hides them), the
 *  old server's list of the library had gaps (`not_listed`), the old server did not have some titles they see
 *  (`not_known`: only to look through, nothing is hidden for it), or
 *  (`existing`) they keep the wider rights they have here: `limits` names each one that is missing.
 *  `titles`: up to three of the `count` titles that are the reason. */
export interface AccessNote {
  user: string;
  library: string;
  reason: 'not_here' | 'holds_more' | 'unknown_titles' | 'not_read' | 'same_name' | 'hidden_folder' | 'rights_unknown' | 'hidden_titles' | 'hidden_missing' | 'not_known' | 'not_listed' | 'existing';
  here: string | null;
  right: 'watch' | 'delete';
  limits?: AccessLimit[];
  count?: number;
  titles?: string[];
}
export interface Renamed { from: string; to: string }
export interface ImportReport {
  dry_run: boolean;
  users: { in_jellyfin: number; created: number; existing: number; admins: number; password_kept: number; reset_required: number; /** they go on with the password of the old server, which confirms it at their first sign-in */ old_password?: boolean; /** who they are */ reset_names?: string[]; /** who has another name here: theirs is taken */ renamed?: Renamed[]; folder_limited: number; folder_limited_unresolved: number; library_access?: AccessNote[]; avatars_copied: number; avatars_missing: number };
  items: Record<string, KindMatch>;
  data: { rows_read: number; played: number; resume: number; favourites: number; created: number; updated: number; unchanged: number; parked: number; dropped: number };
  /** Jellyfin's video conversion setting; absent when it could not be read. */
  transcoding?: { read: boolean; on_in_source: boolean; hardware: string | null; turn_on: boolean };
  skipped_types: Record<string, number>;
  unmatched: Unmatched[];
  unmatched_total: number;
  /** lists the old server ended before the number of entries it gave itself; absent when none did */
  short_lists?: number;
  notes: string[];
  /** absent while the old server has none; `not_shown`: how many seasons and episodes are in a collection, which does not show them yet */
  collections?: { in_source: number; created: number; existing: number; not_shown?: { name: string; count: number }[] };
  /** absent while the old server has none */
  playlists?: { in_source: number; created: number; existing: number; /** others could see these on the old server */ shared?: number; /** private ones none of whose titles are here: no names, only in `unmatched_total` */ private_empty?: number };
}
export interface PathMap { from: string; to: string }
export interface ImportRequest { dbFile: string; imagesDir?: string; pathMaps?: PathMap[]; leaveOut?: string[]; dryRun: boolean }
/** An old server for `POST /admin/import`: over its address with a key, or from a copy of its database. The server never answers with the key. */
export interface OldServer { source: 'jellyfin' | 'emby' | 'plex'; mode: 'api' | 'file'; url?: string; token?: string; dbFile?: string; imagesDir?: string; pathMaps?: PathMap[]; leaveOut?: string[]; dryRun: boolean }
/** A server or database `GET /admin/import/detect` found (also below the read-only `/import` mount). */
interface FoundSource { source: string; mode: string; location: string; version?: string | null; users?: number | null; titles?: number | null }
/** What the take-over of the old libraries does (crates/engine-import/src/libraries.rs). */
export interface OldLibrary {
  /** Its id on the old server, for `leaveOut`. */
  source: string;
  name: string;
  kind: string;
  language: string | null;
  roots: { from: string; to: string | null; status: 'mapped' | 'same' | 'found' | 'missing' | 'refused' | 'inside' | 'removed' }[];
  action: 'create' | 'adopt' | 'keep' | 'skip';
  reason: 'disabled' | 'deselected' | 'feature_off' | 'folder_missing' | 'inside' | 'in_use' | 'overlaps' | 'named' | 'removed' | 'too_many' | null;
  /** The libraries `reason` is about. */
  with: string[];
  /** Libraries here that become part of this one or give way to it. */
  replaces: string[];
  /** Libraries here that keep a part of the folders, because single people have a right to them. */
  beside: string[];
  /** Much more lies in the folders than before: nobody gets access by themselves who could not see all of it. */
  holdsMore: boolean;
}
export interface LibrariesReport {
  dryRun: boolean;
  libraries: OldLibrary[];
  /** Folders here that the old server does not show: they get no library by themselves. */
  leftOut: { name: string; folder: string }[];
  /** False: the file does not say which libraries were switched off. */
  settingsKnown: boolean;
  language: { language: string | null; country: string | null; action: 'take' | 'keep' | 'unknown' };
  notes: string[];
}
export interface SeerrTest {
  ok: boolean;
  version?: string;
  reason?: 'unreachable' | 'key' | 'url';
  /** Set when Seerr still talks to the old Jellyfin: `hint` is `old_jellyfin`, `fixUrl` the address to put into Seerr. */
  hint?: 'old_jellyfin';
  pointsAtOldJellyfin?: boolean;
  fixUrl?: string;
  message?: string;
}
/** What the Seerr move reports (crates/engine-import/src/seerr/run.rs, camelCase). */
export interface SeerrUnmatched { seerrId: number; name: string; requests: number; issues: number }
export interface SeerrCounts { total: number; created: number; unchanged: number; skipped: number }
export interface SeerrProblem { code: string; subject: string }
export interface SeerrReport {
  dryRun: boolean;
  version: string | null;
  users: { total: number; matched: number; byId: number; byName: number; unmatched: SeerrUnmatched[]; rightsSet: number; rightsKept: number; ownQuota: number };
  requests: { total: number; created: number; unchanged: number; skippedNoUser: number; skippedDuplicate: number; byState: Record<string, number> };
  servers: SeerrCounts;
  blocklist: SeerrCounts;
  issues: SeerrCounts & { comments: number; commentsSkipped: number };
  defaults: { rightsSet: boolean; quotaSet: boolean };
  overrides: SeerrCounts;
  watchlist: SeerrCounts;
  sliders: SeerrCounts;
  notifications: SeerrCounts;
  problems: SeerrProblem[];
}
export interface BrowseEntry { name: string; path: string; readable: boolean }
/** `path: null` = the list of allowed roots; `parent: null` = nothing above (at a root the client shows the root list). */
export interface BrowseListing { path: string | null; parent: string | null; entries: BrowseEntry[] }

/** How long a lost connection rests before the job is asked again (a test sets it to 0). */
export const patience = { ms: 2000 };
/** Where a long call is; `total` 0 = nobody knows. `rights`, `states` and `music` count people. */
export interface Progress { step: 'server' | 'titles' | 'collections' | 'rights' | 'playlists' | 'states' | 'music' | 'compare' | 'write'; done: number; total: number }
/** Who watches a long call: hears where it is, and says when they wait no longer. */
export interface Watch { seen?: (p: Progress) => void; signal?: AbortSignal }
type Waits = { job: string; progress?: Progress };
/** How often one call is started again after the page slept. */
const AGAIN = 10;
/** A call that may take many minutes: the server answers in short pieces, so no browser or proxy ends it, and the work goes on there.
 *  A look (`dryRun`) ends there when the page closes or `signal` says so; what writes goes on. */
export async function long<T>(path: string, body: { dryRun?: boolean; [k: string]: unknown }, { seen, signal }: Watch = {}): Promise<T> {
  let job = '';
  const leave = () => void (job && body.dryRun && callToTheEnd('DELETE', `/admin/import/jobs/${encodeURIComponent(job)}`).catch(() => undefined));
  globalThis.addEventListener?.('pagehide', leave);
  signal?.addEventListener('abort', leave);
  try {
    for (let again = 0; ; again++) {
      try {
        return await follow<T>(path, body, (a) => {
          const first = !job;
          job = a.job;
          if (signal?.aborted) void (first && leave()); // later ones left when the signal came
          else if (a.progress) seen?.(a.progress);
        }, signal);
      } catch (e) {
        // The page was away for so long that the server took it for closed.
        if (signal?.aborted || !(e instanceof ApiError && e.message.startsWith('cancelled:'))) throw e;
        if (again === AGAIN) throw new ApiError('offline', 'The job was given up again and again.');
        job = '';
      }
    }
  } finally {
    globalThis.removeEventListener?.('pagehide', leave);
    signal?.removeEventListener('abort', leave);
  }
}
async function follow<T>(path: string, body: object, waits: (a: Waits) => void, signal?: AbortSignal): Promise<T> {
  let a = await call<T | Waits>('POST', path, { ...body, background: true });
  let lost = 0;
  while (a && typeof a === 'object' && 'job' in a) {
    waits(a as Waits);
    signal?.throwIfAborted();
    const at: string = `/admin/import/jobs/${encodeURIComponent((a as Waits).job)}`;
    try {
      a = await call<T | Waits>('GET', at, undefined, {}, signal);
      lost = 0;
    } catch (e) {
      // The server was started again meanwhile: it knows the job no more.
      if (e instanceof ApiError && e.code === 'not_found') throw new ApiError('offline', 'The job is gone.');
      if (!(e instanceof ApiError && e.kind === 'offline') || ++lost > 3) throw e;
      await new Promise((r) => setTimeout(r, patience.ms));
    }
  }
  writes.heard();
  return a as T;
}

export const importApi = {
  // The file must lie under <config>/import/.
  jellyfin: (r: ImportRequest, w?: Watch) => long<ImportReport>('/admin/import/jellyfin', { ...r }, w),
  /** Names, kinds, folders and language of the old libraries; the server scans them after a real run. */
  oldLibraries: (r: ImportRequest, w?: Watch) => long<LibrariesReport>('/admin/import/libraries', { source: 'jellyfin', dbFile: r.dbFile, pathMaps: r.pathMaps, leaveOut: r.leaveOut, dryRun: r.dryRun }, w),
  move: (r: OldServer, w?: Watch) => long<ImportReport>('/admin/import', { ...r }, w),
  moveLibraries: (r: OldServer, w?: Watch) => long<LibrariesReport>('/admin/import/libraries', { ...r }, w),
  /** True while those libraries are still being read: people can not move yet. */
  librariesWaiting: () => call<{ waiting: boolean }>('GET', '/admin/import/libraries').then((r) => r.waiting),
  browse: (path: string | null) => call<BrowseListing>('GET', path ? `/setup/browse?path=${encodeURIComponent(path)}` : '/setup/browse'),
  detect: () => call<{ folders: DetectedFolder[] }>('GET', '/setup/detect').then((r) => r.folders),
  /** `leave`: folders that are to be no library, now and later. */
  saveLibraries: (libs: LibrarySpec[], leave: string[] = []) => call<{ saved: boolean }>('PUT', '/setup/libraries', { libraries: libs, ...(leave.length ? { leave } : {}) }),
  detectImport: () =>
    call<{ found: FoundSource[] }>('GET', '/admin/import/detect').then((r) =>
      r.found.filter((f) => f.source === 'jellyfin' && f.mode === 'file').map((f): DetectedImport => ({ kind: 'jellyfin', path: f.location, version: f.version ?? '', users: f.users ?? 0, items: f.titles ?? 0 }))
    ),
  /** The metadata language in use; `chosen` when somebody (or the move) set it. */
  metadata: () => call<MetadataChoice & { chosen: boolean }>('GET', '/setup/metadata'),
  saveMetadata: (m: MetadataChoice) => call<{ saved: boolean }>('PUT', '/setup/metadata', m),
  complete: () => call<{ done: boolean }>('POST', '/setup/complete'),
  seerrTest: (url: string, apiKey: string) => call<SeerrTest>('POST', '/setup/seerr/test', { url, apiKey }),
  seerrRead: () => call<{ connected: boolean; url: string | null }>('GET', '/setup/seerr'),
  /** Moves from this Seerr, or from the saved one without `from`; `dryRun` only plans. */
  seerrImport: (dryRun: boolean, from?: { url: string; apiKey: string }) => long<SeerrReport>('/admin/import/seerr', { ...from, dryRun }),
  seerrSave: (url: string, apiKey: string) => call<{ saved: boolean }>('PUT', '/setup/seerr', { url, apiKey })
};
