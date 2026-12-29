// Playlists and Quick Connect approval (v1). Every call is the signed-in person's own.
import { call, qs } from './core';
import type { Item } from './types';

export interface Playlist { id: string; name: string; media: 'audio' | 'video'; itemCount: number; createdAt: number; updatedAt: number }
/** One place in a playlist: `entryId` names the place (move and remove use it), the same item may appear twice. */
export interface PlaylistRow { entryId: string; item: Item }
export interface PlaylistPage { playlist: Playlist; items: PlaylistRow[]; nextCursor?: string | null; total: number }
/** What a device asks to connect: shown to the person who approves. */
export interface QcInfo { code: string; client: string; deviceName: string; clientVersion: string; approved: boolean; expiresAt: number }

export const playlistsApi = {
  playlists: () => call<{ playlists: Playlist[] }>('GET', '/playlists').then((r) => r.playlists),
  playlist: (id: string, q: { cursor?: string; limit?: number } = {}) => call<PlaylistPage>('GET', `/playlists/${id}${qs(q)}`),
  createPlaylist: (name: string, itemIds: string[] = [], media?: 'audio' | 'video') => call<Playlist>('POST', '/playlists', { name, itemIds, ...(media ? { media } : {}) }),
  renamePlaylist: (id: string, name: string) => call<Playlist>('PATCH', `/playlists/${id}`, { name }),
  deletePlaylist: (id: string) => call<void>('DELETE', `/playlists/${id}`),
  addToPlaylist: (id: string, itemIds: string[]) => call<{ entryIds: string[] }>('POST', `/playlists/${id}/items`, { itemIds }),
  removeFromPlaylist: (id: string, entryIds: string[]) => call<void>('POST', `/playlists/${id}/items/remove`, { entryIds }),
  /** `index` is where the entry ends (0 = first). */
  moveEntry: (id: string, entry: string, index: number) => call<void>('POST', `/playlists/${id}/items/${entry}/move`, { index }),

  /** The device behind a code, for the confirm sheet. 404 = unknown, used or expired code. */
  qcInfo: (code: string) => call<QcInfo>('GET', `/auth/quick-connect/${encodeURIComponent(code)}`),
  qcApprove: (code: string) => call<void>('POST', `/auth/quick-connect/${encodeURIComponent(code)}/approve`),
  qcDeny: (code: string) => call<void>('POST', `/auth/quick-connect/${encodeURIComponent(code)}/deny`)
};
