// Setup steps 2-5 as plain functions, so the screens only draw. One enum per screen, never loose flags.
import type { BrowseListing, DetectedFolder, FolderKind, LibrarySpec, MetadataChoice } from '../api/import';

export type Step = 'import' | 'libraries' | 'language' | 'done';
/** The old server comes first: libraries and language then show what it brought along. */
export const STEPS: Step[] = ['import', 'libraries', 'language', 'done'];
/** Step 1 is the account; the numbers shown to the person start at 2. */
export const stepNumber = (s: Step) => STEPS.indexOf(s) + 2;
export const nextStep = (s: Step): Step => STEPS[Math.min(STEPS.indexOf(s) + 1, STEPS.length - 1)];
export const prevStep = (s: Step): Step => STEPS[Math.max(STEPS.indexOf(s) - 1, 0)];

/** The step this browser stands at, so a reload goes on there. The server only knows that the set-up is not finished (`setupPending`). */
const STEP_KEY = 'swiftly.setupStep';
export function keepStep(s: Step | null) {
  try {
    if (s) localStorage.setItem(STEP_KEY, s);
    else localStorage.removeItem(STEP_KEY);
  } catch {
    /* no storage: a reload starts at the first step again */
  }
}
export function keptStep(): Step | null {
  try {
    const s = localStorage.getItem(STEP_KEY);
    return STEPS.find((x) => x === s) ?? null;
  } catch {
    return null;
  }
}

export interface Folder extends DetectedFolder { included: boolean; added: boolean }

/** The libraries screen. `empty` still shows the add field; `saveFailed` keeps the list so nothing is lost. */
export type Libraries =
  | { kind: 'detecting' }
  | { kind: 'offline' }
  | { kind: 'error'; message: string }
  | { kind: 'empty'; folders: Folder[] }
  | { kind: 'list'; folders: Folder[] }
  | { kind: 'saving'; folders: Folder[] }
  | { kind: 'saveFailed'; folders: Folder[]; message: string };

/** Detected folders start ticked when we can read them, they hold videos or music and the old server showed them too. */
export const fromDetected = (d: DetectedFolder[]): Libraries => {
  const folders = d.map((f) => ({ ...f, included: f.readable && f.videoCount > 0 && !f.leftOut, added: false }));
  return folders.length ? { kind: 'list', folders } : { kind: 'empty', folders: [] };
};

const withFolders = (s: Libraries, folders: Folder[]): Libraries => {
  if (s.kind === 'detecting' || s.kind === 'offline' || s.kind === 'error') return s;
  if (s.kind === 'saving') return s;
  return folders.length ? { kind: 'list', folders } : { kind: 'empty', folders };
};
export const foldersOf = (s: Libraries): Folder[] => ('folders' in s ? s.folders : []);

export const toggle = (s: Libraries, path: string) =>
  withFolders(s, foldersOf(s).map((f) => (f.path === path && f.readable ? { ...f, included: !f.included } : f)));
export const setKind = (s: Libraries, path: string, kind: FolderKind) => withFolders(s, foldersOf(s).map((f) => (f.path === path ? { ...f, kind } : f)));
export const remove = (s: Libraries, path: string) => withFolders(s, foldersOf(s).filter((f) => f.path !== path));

/** Roots the server accepts (R4 1.4); the server still decides. Never `/`, `/home`, `/proc`, `/sys`. */
const ROOTS = ['/media', '/data', '/movies', '/tv', '/music', '/mnt'];
export type AddResult = { ok: true; state: Libraries } | { ok: false; reason: 'relative' | 'root' | 'duplicate' };
export const addFolder = (s: Libraries, raw: string, kind: FolderKind = 'movies'): AddResult => {
  const path = raw.trim().replace(/\/+$/, '');
  if (raw.trim().startsWith('/') && path === '') return { ok: false, reason: 'root' };
  if (!path.startsWith('/')) return { ok: false, reason: 'relative' };
  if (!ROOTS.some((r) => path === r || path.startsWith(r + '/'))) return { ok: false, reason: 'root' };
  if (foldersOf(s).some((f) => f.path === path)) return { ok: false, reason: 'duplicate' };
  const f: Folder = { path, name: path.split('/').pop() || path, kind, videoCount: 0, readable: true, included: true, added: true };
  return { ok: true, state: withFolders(s, [...foldersOf(s), f]) };
};

export const chosen = (s: Libraries): LibrarySpec[] => foldersOf(s).filter((f) => f.included).map(({ path, name, kind }) => ({ path, name, kind }));
/** What the server offered and the person unticked. An empty folder is not among them: nobody ticks it, and films may come later. */
export const unticked = (s: Libraries): string[] => foldersOf(s).filter((f) => f.readable && !f.included && !f.added && f.videoCount > 0).map((f) => f.path);
export const canSave = (s: Libraries) => (s.kind === 'list' || s.kind === 'saveFailed') && chosen(s).length > 0;

/** Metadata languages and countries the pickers offer. */
export const LANGUAGES = ['de', 'en', 'fr', 'es', 'it', 'nl'] as const;
export const COUNTRIES = ['DE', 'AT', 'CH', 'GB', 'US', 'FR', 'ES', 'IT', 'NL'] as const;
/** The offered values, plus one the old server brought that is not among them. */
export const choices = (offered: readonly string[], current: string): string[] => (offered.includes(current) ? [...offered] : [current, ...offered]);
/** What the pickers start on: the browser's language, also one they do not offer (`choices` adds it), so nobody is moved to English unasked. */
export function defaultLocale(nav: string | undefined): MetadataChoice {
  const [l, ...rest] = (nav ?? '').split('-');
  if (!/^[a-z]{2}$/i.test(l)) return { language: 'en', country: 'US' };
  const language = l.toLowerCase();
  // `zh-Hant-TW`: the country is the two-letter part, wherever it stands. Without one the server derives it from the language.
  const country = rest.find((p) => /^[a-z]{2}$/i.test(p))?.toUpperCase() ?? (language === 'de' ? 'DE' : language === 'en' ? 'US' : '');
  return { language, country };
}

/**
 * Where /setup starts. A server with no admin yet shows the account step. A server whose first admin exists but who
 * has not finished the wizard (`setupPending`) resumes at step 2 for the signed-in person; anyone else goes to sign-in.
 */
export type Entry = 'account' | 'resume' | 'login';
export const entryFor = (sys: { setupRequired: boolean; setupPending?: boolean }, signedIn: boolean): Entry =>
  sys.setupRequired ? 'account' : sys.setupPending && signedIn ? 'resume' : 'login';

/** Picking a folder on the server: one state for the whole picker. `path: null` is the list of allowed roots. */
export type Browse =
  | { kind: 'loading'; path: string | null }
  | { kind: 'error'; path: string | null; message: string }
  | { kind: 'empty'; listing: BrowseListing }
  | { kind: 'list'; listing: BrowseListing };
export const browseLoaded = (listing: BrowseListing): Browse => (listing.entries.length ? { kind: 'list', listing } : { kind: 'empty', listing });
export const browseListing = (b: Browse): BrowseListing | null => (b.kind === 'list' || b.kind === 'empty' ? b.listing : null);
/** One level up: the parent folder, or the root list when we stand on a root; null when already at the root list. */
export const upTarget = (l: BrowseListing): string | null | undefined => (l.path === null ? undefined : l.parent);
/** A folder can be chosen when we stand in one (not on the root list) and it is not in the list yet. */
export const canChoose = (b: Browse, s: Libraries) => {
  const l = browseListing(b);
  return !!l && l.path !== null && !foldersOf(s).some((f) => f.path === l.path);
};

/** Add the folder the person picked in the browser (the server already limited what it shows). */
export const addPicked = (s: Libraries, path: string, kind: FolderKind = 'movies'): AddResult => {
  if (foldersOf(s).some((f) => f.path === path)) return { ok: false, reason: 'duplicate' };
  const f: Folder = { path, name: path.split('/').pop() || path, kind, videoCount: 0, readable: true, included: true, added: true };
  return { ok: true, state: withFolders(s, [...foldersOf(s), f]) };
};
