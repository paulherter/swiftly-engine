// Playlists and Quick Connect approval (v1). Every call is the signed-in person's own.
import { call, qs } from './core';
import type { Item, ItemsQuery } from './types';

export interface Playlist { id: string; name: string; media: 'audio' | 'video'; itemCount: number; createdAt: number; updatedAt: number; /** it fills itself: titles cannot be added, moved or taken out */ auto?: boolean }
/** What fills a list by itself: the filter of a library. */
export type ListRule = { kind: 'movie' | 'series' } & Pick<ItemsQuery, 'libraryId' | 'genre' | 'begun' | 'played' | 'favorite' | 'resolution' | 'audio' | 'sort' | 'order' | 'seed'>;
/** One place in a playlist: `entryId` names the place (move and remove use it), the same item may appear twice. */
export interface PlaylistRow { entryId: string; item: Item }
export interface PlaylistPage { playlist: Playlist; items: PlaylistRow[]; nextCursor?: string | null; total: number }
/** What a device asks to connect: shown to the person who approves. */
export interface QcInfo { code: string; client: string; deviceName: string; clientVersion: string; approved: boolean; expiresAt: number }

/** A song as the file of another service names it. */
export interface ListedSong { title: string; artist: string; album?: string | null; durationMs?: number | null }
/** A song of a file that could be one of these; `index` is its place in the file. */
export interface UnsureSong extends ListedSong { index: number; /** the playlist of `before` does not have it yet */ isNew: boolean; /** the first one is worth a suggestion */ likely: boolean; options: (ListedSong & { id: string })[] }
export interface SongFile { fileName: string; text: string; /** which playlist of the file, 0 is the first */ list?: number }
export interface ImportPreview { lists: { name: string; count: number }[]; list: number; name: string; total: number; found: number; missing: number; uncertain: UnsureSong[]; /** the file was imported before */ before?: { playlistId: string; name: string; found: number; missing: number } | null }
/** Everything somebody asked for with one press on a playlist. */
export interface RequestGroup { id: string; name: string; playlistId?: string | null; userId: string; userName?: string | null; state: 'pending' | 'running' | 'declined'; held?: 'limit' | 'service' | null; total: number; here: number; coming: number; waiting: number; /** of those that wait: nobody said yes yet */ undecided?: number; failed: number; notFound: number; requestedAt?: number | null; mayDecide: boolean; mayCancel: boolean }
export type MissingState = 'missing' | 'waiting' | 'coming' | 'notFound' | 'failed';
export interface MissingSong extends ListedSong { id: string; state: MissingState; /** so many songs of the playlist stand before it */ before: number }
export interface MissingSongs { songs: MissingSong[]; mayRequest: boolean; group?: RequestGroup | null }

export const playlistsApi = {
  playlists: () => call<{ playlists: Playlist[] }>('GET', '/playlists').then((r) => r.playlists),
  playlist: (id: string, q: { cursor?: string; limit?: number } = {}) => call<PlaylistPage>('GET', `/playlists/${id}${qs(q)}`),
  createPlaylist: (name: string, itemIds: string[] = [], media?: 'audio' | 'video') => call<Playlist>('POST', '/playlists', { name, itemIds, ...(media ? { media } : {}) }),
  createRuleList: (name: string, rule: ListRule) => call<Playlist>('POST', '/playlists', { name, rule }),
  renamePlaylist: (id: string, name: string) => call<Playlist>('PATCH', `/playlists/${id}`, { name }),
  deletePlaylist: (id: string) => call<void>('DELETE', `/playlists/${id}`),
  addToPlaylist: (id: string, itemIds: string[]) => call<{ entryIds: string[] }>('POST', `/playlists/${id}/items`, { itemIds }),
  removeFromPlaylist: (id: string, entryIds: string[]) => call<void>('POST', `/playlists/${id}/items/remove`, { entryIds }),
  previewImport: (f: SongFile) => call<ImportPreview>('POST', '/playlists/import/preview', f),
  /** `picks`: for the unsure songs by their index the id of an option, `missing` or `out`. `into`: add to this playlist. */
  importPlaylist: (b: SongFile & { name?: string; picks: Record<string, string>; into?: string }) => call<{ playlistId: string; found: number; missing: number }>('POST', '/playlists/import', b),
  missingSongs: (id: string) => call<MissingSongs>('GET', `/playlists/${id}/missing`),
  dropMissing: (id: string, ids: string[]) => call<void>('POST', `/playlists/${id}/missing/remove`, { ids }),
  requestMissing: (id: string) => call<RequestGroup>('POST', `/playlists/${id}/missing/request`),
  requestGroups: () => call<{ groups: RequestGroup[] }>('GET', '/music/request-groups').then((r) => r.groups),
  requestGroup: (id: string) => call<RequestGroup & { songs: Omit<MissingSong, 'before'>[] }>('GET', `/music/request-groups/${id}`),
  cancelGroup: (id: string) => call<void>('DELETE', `/music/request-groups/${id}`),
  /** For the songs that were there at `requestedAt`; 409 when some came since. */
  approveGroup: (g: RequestGroup) => call<RequestGroup>('POST', `/music/request-groups/${g.id}/approve${g.requestedAt ? `?requestedAt=${g.requestedAt}` : ''}`),
  declineGroup: (id: string) => call<RequestGroup>('POST', `/music/request-groups/${id}/decline`),
  /** `index` is where the entry ends (0 = first). */
  moveEntry: (id: string, entry: string, index: number) => call<void>('POST', `/playlists/${id}/items/${entry}/move`, { index }),

  /** The device behind a code, for the confirm sheet. 404 = unknown, used or expired code. */
  qcInfo: (code: string) => call<QcInfo>('GET', `/auth/quick-connect/${encodeURIComponent(code)}`),
  qcApprove: (code: string) => call<void>('POST', `/auth/quick-connect/${encodeURIComponent(code)}/approve`),
  qcDeny: (code: string) => call<void>('POST', `/auth/quick-connect/${encodeURIComponent(code)}/deny`)
};
