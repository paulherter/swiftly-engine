// Watched marks kept equal with Simkl (docs/API.md, "Watched marks (Simkl)"). Tokens never come back.
import { call } from './core';

export interface WatchCount { films: number; episodes: number }
export interface WatchLink {
  service: 'simkl';
  /** false until the administrator has set the client id. */
  available: boolean;
  /** connecting = the code waits for the yes at simkl.com; checking = the first look counts; preview = the numbers wait for the yes here. */
  state: 'unlinked' | 'connecting' | 'checking' | 'preview' | 'on' | 'paused' | 'refused';
  username: string | null;
  code: string | null;
  url: string | null;
  codeEndsAt: number | null;
  toServer: WatchCount | null;
  toService: WatchCount | null;
  lastOkAt: number | null;
  lastError: string | null;
}
interface WatchState { services: WatchLink[] }
const one = (s: WatchState): WatchLink => s.services[0];

export const watchApi = {
  get: () => call<WatchState>('GET', '/me/watch-sync').then(one),
  put: (p: { simklEnabled?: boolean; syncNow?: boolean }) => call<WatchState>('PUT', '/me/watch-sync', p).then(one),
  start: () => call<WatchState>('POST', '/me/watch-sync/simkl/start').then(one),
  unlink: () => call<WatchState>('DELETE', '/me/watch-sync').then(one),
  admin: () => call<{ simklClientId: string | null }>('GET', '/admin/watch-sync'),
  setAdmin: (simklClientId: string) => call<{ simklClientId: string | null }>('PUT', '/admin/watch-sync', { simklClientId })
};
