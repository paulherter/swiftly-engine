// Scrobbling links (docs/API.md, "Scrobbling (ListenBrainz and Last.fm)"). Tokens go in, never come back.
import { call, qs } from './core';

export type ScrobbleService = 'listenbrainz' | 'lastfm';
export interface ScrobbleLink {
  service: ScrobbleService;
  /** false for Last.fm until the administrator has set the application key. */
  available: boolean;
  linked: boolean;
  /** false = paused. */
  enabled: boolean;
  username: string | null;
  lastOkAt: number | null;
  lastError: string | null;
  /** Listens waiting in the queue. */
  pending: number;
}
export interface ScrobbleState { services: ScrobbleLink[] }
export type ScrobblePatch = { listenbrainzToken?: string; listenbrainzEnabled?: boolean; lastfmEnabled?: boolean };

export const scrobbleApi = {
  get: () => call<ScrobbleState>('GET', '/me/scrobbling'),
  put: (p: ScrobblePatch) => call<ScrobbleState>('PUT', '/me/scrobbling', p),
  unlink: (service: ScrobbleService) => call<ScrobbleState>('DELETE', `/me/scrobbling${qs({ service })}`),
  /** The administrator's key of the Last.fm application; the secret never comes back. */
  setApp: (lastfmApiKey: string, lastfmApiSecret: string) => call<unknown>('PUT', '/admin/scrobbling', { lastfmApiKey, lastfmApiSecret }),
  lastfmStart: () => call<{ authUrl: string }>('POST', '/me/scrobbling/lastfm/start')
};
