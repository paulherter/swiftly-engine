// The inbox "Mitteilungen" of the signed-in person (crates/engine-api-swiftly/API.md, Notices). Own account only.
import { call, qs } from './core';

/** What a notice is about right now. `itemId`: it is here and may be opened (of a song the album). */
export interface NoticeAbout {
  kind: 'movie' | 'series' | 'artist' | 'album' | 'track';
  itemId: string | null;
  /** The mark of its picture in the library: a new picture has a new one. */
  imageTag?: string | null;
  tmdbId: number | null;
  mbid: string | null;
  /** A path at TMDB. */
  poster: string | null;
  /** Music that is not here: a route of the engine. */
  pictureUrl: string | null;
}
export interface Notice {
  id: number;
  event: string;
  titleKey: string;
  /** Names and numbers for the text, never a sentence. */
  args: Record<string, unknown>;
  itemId: string | null;
  /** Missing from an older engine, null for a notice about no title. */
  about?: NoticeAbout | null;
  requestId: string | null;
  /** A wish for a title to be deleted; missing from an older engine. */
  deleteRequestId?: string | null;
  issueId: string | null;
  /** Unix ms. */
  createdAt: number;
  /** Unix ms; null = unread. */
  readAt: number | null;
  alert: boolean;
}
export interface NoticeList { notices: Notice[]; unread: number; cursor: number | null }

/** One event of the inbox: `inbox` = it stands in the bell, `alert` = the app says it aloud. */
export interface NoticePref { event: string; inbox: boolean; alert: boolean }
/** An app of this person that shows notices (not a sign-in). */
export interface NoticeDevice { id: string; platform: string; app: string; name: string; createdAt: number; lastSeenAt: number | null }

export const noticesApi = {
  settings: () => call<{ events: NoticePref[] }>('GET', '/me/notice-settings').then((r) => r.events),
  saveSettings: (events: NoticePref[]) => call<{ events: NoticePref[] }>('PUT', '/me/notice-settings', { events }).then((r) => r.events),
  devices: () => call<{ devices: NoticeDevice[] }>('GET', '/me/devices').then((r) => r.devices),
  removeDevice: (id: string) => call<{ deleted: boolean }>('DELETE', `/me/devices/${encodeURIComponent(id)}`),
  list: (limit = 30) => call<NoticeList>('GET', `/me/notices${qs({ limit })}`),
  unread: () => call<{ unread: number }>('GET', '/me/notices/unread-count').then((r) => r.unread),
  markRead: (ids: number[]) => call<{ unread: number }>('POST', '/me/notices/read', { ids }),
  markAllRead: () => call<{ unread: number }>('POST', '/me/notices/read', { all: true }),
  remove: (ids: number[]) => call<{ unread: number }>('POST', '/me/notices/remove', { ids }),
  /** Everything up to the newest one on the screen: what came since stays. */
  removeAll: (upto: number) => call<{ unread: number }>('POST', '/me/notices/remove', { all: true, upto })
};
