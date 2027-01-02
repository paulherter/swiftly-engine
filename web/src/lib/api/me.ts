// The own settings of the signed-in user (crates/engine-api-swiftly/src/me_settings.rs). Own account only: no id is ever sent.
import { ApiError, api, call, csrf, together } from './core';
import type { User } from './types';

export type SubtitleMode = 'Default' | 'Always' | 'OnlyForced' | 'None' | 'Smart';
export type UiLanguage = 'auto' | 'de' | 'en';
/** The Jellyfin user configuration fields under Swiftly names, plus the display language. */
export interface MySettings {
  subtitleMode: SubtitleMode;
  subtitleLanguagePreference: string | null;
  audioLanguagePreference: string | null;
  enableNextEpisodeAutoPlay: boolean;
  autoSkipIntro: boolean;
  rememberAudioSelections: boolean;
  rememberSubtitleSelections: boolean;
  language: UiLanguage;
  /** The subtitle look of the account; null = never chosen (the browser's value stays). */
  subtitleSize: 'small' | 'normal' | 'large' | null;
  subtitleColour: 'white' | 'yellow' | 'grey' | null;
  subtitleBackground: boolean | null;
  subtitlePosition: 'bottom' | 'raised' | null;
  /** The arrivals of the start page this person closed (request ids, newest last); an older server does not say it. */
  arrivalsClosed?: string[];
  /** When arrivals were asked for the first time (Unix ms): what was here by then is no news. */
  arrivalsSince?: number | null;
  /** This person closed the card that leads to the app of this half; an older server does not say it. */
  playerCardClosed?: boolean;
  musicCardClosed?: boolean;
  /** An easy PIN is set (for the "who is watching" screen on the home network). */
  hasPin: boolean;
  hasAvatar: boolean;
  avatarTag: string | null;
}
export type MySettingsPatch = Partial<Pick<MySettings, 'playerCardClosed' | 'musicCardClosed' | 'subtitleMode' | 'subtitleLanguagePreference' | 'audioLanguagePreference' | 'enableNextEpisodeAutoPlay' | 'autoSkipIntro' | 'rememberAudioSelections' | 'rememberSubtitleSelections' | 'language' | 'subtitleSize' | 'subtitleColour' | 'subtitleBackground' | 'subtitlePosition' | 'arrivalsClosed'>>;

/** `GET|PUT|DELETE /me/home-layout`: the person's own order of the home rows; empty = default order. */
export interface HomeLayoutRow { id: string; hidden: boolean }
export interface HomeLayout { sections: HomeLayoutRow[] }

/** One place where the person is signed in; `current` is this browser. */
export interface SignIn { id: string; name: string; app: string; lastSeenAt: number; current: boolean }

export const meApi = {
  /** Who this sign-in is and what it may do right now. */
  who: () => call<{ user: User }>('GET', '/me').then((r) => r.user),
  signIns: () => call<{ signIns: SignIn[] }>('GET', '/me/sign-ins').then((r) => r.signIns),
  endSignIn: (id: string) => call<unknown>('DELETE', `/me/sign-ins/${encodeURIComponent(id)}`),
  homeLayout: () => call<HomeLayout>('GET', '/me/home-layout'),
  saveHomeLayout: (sections: HomeLayoutRow[]) => call<HomeLayout>('PUT', '/me/home-layout', { sections }),
  resetHomeLayout: () => call<HomeLayout>('DELETE', '/me/home-layout'),
  settings: () => together<MySettings>('/me/settings'),
  /** `arrivalsSince`: from now on; the first time counts. */
  saveSettings: (p: MySettingsPatch | { arrivalsSince: true }) => call<MySettings>('PUT', '/me/settings', p),
  changePassword: (current: string, next: string) => call<void>('POST', '/me/password', { current, new: next }),
  /** `pin` null removes it; `current` is the account password (needed when the account has one). */
  setPin: (pin: string | null, current: string) => call<void>('POST', '/me/pin', { pin, ...(current ? { current } : {}) }),
  removeAvatar: () => call<void>('DELETE', '/me/avatar'),
  /** The body is the picture itself (JPEG, PNG or WebP). */
  async setAvatar(file: Blob): Promise<void> {
    let res: Response;
    try {
      res = await fetch(api('/me/avatar'), { method: 'PUT', headers: { 'content-type': file.type || 'application/octet-stream', 'x-csrf-token': csrf() }, credentials: 'same-origin', body: file });
    } catch {
      throw new ApiError('offline', 'The server did not answer.');
    }
    if (!res.ok) {
      const e = (await res.json().catch(() => null)) as { code?: string; message?: string } | null;
      throw new ApiError(res.status >= 502 ? 'offline' : 'server', e?.message ?? `HTTP ${res.status}`, e?.code ?? '');
    }
  }
};
