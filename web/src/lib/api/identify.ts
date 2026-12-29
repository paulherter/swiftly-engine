// Fixing a title by hand (administrators): /swiftly/v1/admin/items/{id}/… (crates/engine-api-swiftly/src/identify.rs).
import { api, call, csrf, qs } from './core';
import type { Item } from './types';
import { ApiError } from './core';
import { errorText } from './error-text';
import { t } from '../i18n';

export interface Candidate { provider: string; id: string; title: string; year?: number; overview?: string; kind?: 'album' | 'ep' | 'single' | 'other' }
export interface RemoteImage { kind: 'primary' | 'backdrop' | 'logo'; url: string; thumbUrl: string; width?: number; height?: number; language?: string; rating?: number; votes?: number }
/** Picture types of the image API (Pictures table in docs/API.md) that the picker can set by hand. */
export type PictureKind = 'primary' | 'backdrop' | 'logo' | 'banner' | 'thumb' | 'disc';
/** Names to add and take away on every chosen episode (one list field). */
export interface ListChange { add: string[]; remove: string[] }
export interface EpisodeBatch { ids: string[]; genres?: ListChange; studios?: ListChange; tags?: ListChange; officialRating?: string; communityRating?: number; lockFields?: string[]; unlockFields?: string[] }
export interface PersonLine { name: string; kind: 'actor' | 'guest' | 'director' | 'writer' | 'producer'; role?: string }
export type CastLine = PersonLine & { key: number };
export interface TrackEdit { id: string; title?: string; disc?: number; trackNumber?: number; trackArtist?: string }
export interface ItemEdit { title?: string; officialRating?: string; sortTitle?: string; year?: number; overview?: string; genres?: string[]; communityRating?: number; studios?: string[]; tags?: string[]; people?: PersonLine[]; lockedFields?: string[]; albumArtist?: string; disc?: number; trackNumber?: number; trackArtist?: string; tracks?: TrackEdit[] }
export interface ItemEditState { genres: string[]; studios: string[]; tags: string[]; people: PersonLine[]; lockedFields: string[] }
export interface LibraryOptions { language?: string; country?: string; nfoRead: boolean; nfoWrite: boolean; chapterImages: boolean; trickplay: boolean; introDetection: boolean; watch: boolean }
export type LibraryOptionsPatch = Partial<Omit<LibraryOptions, 'language' | 'country'>> & { language?: string; country?: string };

export const identifyApi = {
  identifySearch: (id: string, q: { name?: string; year?: number }) => call<{ candidates: Candidate[] }>('POST', `/admin/items/${id}/identify/search`, q).then((r) => r.candidates),
  identifyApply: (id: string, tmdbId: string) => call<void>('POST', `/admin/items/${id}/identify`, { provider: 'tmdb', id: tmdbId }),
  editItem: (id: string, edit: ItemEdit) => call<void>('PATCH', `/admin/items/${id}`, edit),
  remoteImages: (id: string, kind: RemoteImage['kind']) => call<{ images: RemoteImage[] }>('GET', `/admin/items/${id}/remote-images${qs({ kind })}`).then((r) => r.images),
  editEpisodes: (parentId: string, b: EpisodeBatch) => call<void>('PATCH', `/admin/items/${parentId}/episodes`, b),
  uploadImage: (id: string, kind: PictureKind, file: File) => uploadPicture(id, kind, file),
  deleteImage: (id: string, kind: PictureKind) => call<void>('DELETE', `/admin/items/${id}/images/${kind}`),
  editState: (id: string) => call<ItemEditState>('GET', `/admin/items/${id}/edit`),
  refreshItem: (id: string, replaceImages: boolean) => call<void>('POST', `/admin/items/${id}/refresh`, { replaceImages }),
  libraryOptions: (id: string) => call<LibraryOptions>('GET', `/admin/libraries/${id}/options`),
  renameLibrary: (id: string, name: string) => call<{ name: string }>('PATCH', `/admin/libraries/${id}`, { name }),
  setLibraryOptions: (id: string, patch: LibraryOptionsPatch) => call<LibraryOptions>('PUT', `/admin/libraries/${id}/options`, patch),
  setRemoteImage: (id: string, kind: RemoteImage['kind'], url: string) => call<void>('POST', `/admin/items/${id}/remote-images`, { kind, url })
};

/** What the identify sheet needs from an album or artist card (it only reads id, title, year and kind). */
export function musicTarget(kind: 'album' | 'artist', id: string, title: string, year?: number): Item {
  return { id, kind, title, sortTitle: title, year, files: [], addedAt: 0, modifiedAt: 0, rev: 0, libraryId: '' } as unknown as Item;
}

/** The bold line of a candidate: "Rich Man (2025)", just the title when there is no year. */
export function candidateTitle(c: Pick<Candidate, 'title' | 'year'>): string {
  return c.year ? `${c.title} (${c.year})` : c.title;
}

/** The small neutral label of an album's release type; nothing for films and artists. */
export function releaseLabel(kind: Candidate['kind']): string {
  switch (kind) {
    case 'album':
      return t('Album');
    case 'ep':
      return t('EP');
    case 'single':
      return t('Single');
    case 'other':
      return t('Andere');
    default:
      return '';
  }
}

/** Why a search failed. A switched-off provider gets its own plain line, everything else the shared one. */
export function searchProblem(e: unknown, music: boolean): string {
  if (e instanceof ApiError && e.code === 'metadata_off') {
    return music
      ? t('Musikdaten sind aus: Die Suche über MusicBrainz ist auf diesem Server abgeschaltet.')
      : t('Filmdaten sind aus: Ohne TMDB-Schlüssel kann Swiftly hier nicht suchen. Den Schlüssel trägst du in den Einstellungen unter Anfragen ein.');
  }
  return errorText(e);
}

/** The picture types that make sense for an item kind (Jellyfin's lists): disc art only for films and albums, no logo for an album. */
export function pictureKinds(kind: string): PictureKind[] {
  switch (kind) {
    case 'movie':
      return ['primary', 'backdrop', 'logo', 'banner', 'thumb', 'disc'];
    case 'series':
      return ['primary', 'backdrop', 'logo', 'banner', 'thumb'];
    case 'album':
      return ['primary', 'backdrop', 'banner', 'thumb', 'disc'];
    default:
      return ['primary'];
  }
}

/** Only the three types the provider lists offer ready-made pictures; the rest is an own file. */
export const providerPictures = (itemKind: string, kind: PictureKind): boolean => (itemKind === 'movie' || itemKind === 'series') && (kind === 'primary' || kind === 'backdrop' || kind === 'logo');

/** Whether a list change says anything. */
export const listChanged = (c: ListChange): boolean => c.add.length > 0 || c.remove.length > 0;

/** An own picture goes up as the raw file (the server judges the bytes, never the name). */
async function uploadPicture(id: string, kind: PictureKind, file: File): Promise<void> {
  let res: Response;
  try {
    res = await fetch(api(`/admin/items/${id}/images/${kind}`), { method: 'PUT', headers: { 'x-csrf-token': csrf(), 'content-type': file.type || 'application/octet-stream' }, credentials: 'same-origin', body: file });
  } catch {
    throw new ApiError('offline', 'The server did not answer.');
  }
  if (res.status === 401) throw new ApiError('unauthorized', 'Signed out.', 'unauthorized');
  if (!res.ok) {
    const e = (await res.json().catch(() => null)) as { code?: string; message?: string } | null;
    throw new ApiError('server', e?.message ?? `HTTP ${res.status}`, e?.code ?? '', 0, res.status);
  }
}

/** The fields "Vor dem Aktualisieren schützen" stands for (engine field names). */
export const LOCKABLE = ['title', 'sort_title', 'year', 'overview', 'genres', 'studios', 'tags', 'people', 'community_rating', 'official_rating'];

/**
 * What stays as it is on a refresh after a save. `choice` is the switch once a person pressed it: on locks every field, off opens
 * all of them. Left alone, what was locked stays locked and every written field joins it (the server does the same).
 */
export function locksAfter(locked: string[], wrote: string[], choice: boolean | null): string[] {
  if (choice === false) return [];
  return [...new Set([...locked, ...(choice ? LOCKABLE : wrote)])];
}

/** What is typed into "Titel suchen": a year at the end narrows the search, "Metropolis 1927" or "Metropolis (1927)". */
export function searchWords(text: string): { name: string; year?: number } {
  const m = /^(.+?)[\s,]+\(?((?:18|19|20|21)\d\d)\)?$/.exec(text.trim());
  return m ? { name: m[1].trim(), year: Number(m[2]) } : { name: text.trim() };
}
