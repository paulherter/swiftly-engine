// Sign-in: the v1 session routes and Quick Connect (Jellyfin routes, anonymous).
import { ApiError, call, deviceId, root, together } from './core';
import { browserName } from './browser-name';
import type { LoginResponse, System } from './types';

export interface PublicUser { id: string; name: string; hasPassword: boolean; hasPin: boolean; hasAvatar: boolean }

/** What the list of devices says about this browser. */
export const thisDevice = () => ({ deviceId: deviceId(), deviceName: browserName(), client: 'Swiftly Web', clientVersion: '0.1.0' });

export const authApi = {
  // The frame of music waits for it, and the bar asks the moment it is there.
  system: () => together<System>('/system', 100),
  /** Who may be picked at sign-in. Only the home network is told; from outside the list is empty. */
  household: () => call<PublicUser[]>('GET', '/auth/users'),
  login: (username: string, password: string) =>
    call<LoginResponse>('POST', '/auth/login', { username, password, ...thisDevice() }, { 'x-swiftly-session': 'cookie' }),
  /** Ends this sign-in on the server and clears the cookies. */
  logout: () => call<void>('POST', '/auth/logout', {}),
  /** Turns the token of another sign-in (Quick Connect) into the session cookie; the page never keeps the token. */
  startSession: (token: string) => call<void>('POST', '/auth/session', {}, { authorization: `Bearer ${token}` })
};

/** Quick Connect: the Jellyfin routes of the engine (anonymous). The token it returns is the same session token the v1 routes take as bearer. */
export interface QcStart { code: string; secret: string; startedAt: number }
export interface QcUser { id: string; name: string; isAdmin: boolean }
const clientHeader = () => `MediaBrowser Client="Swiftly Web", Device="${browserName()}", DeviceId="${deviceId()}", Version="0.1.0"`;
async function qcCall<T>(method: string, path: string, body?: unknown): Promise<T> {
  let res: Response;
  try {
    res = await fetch(new URL(path, root()).href, {
      method,
      headers: { authorization: clientHeader(), ...(body === undefined ? {} : { 'content-type': 'application/json' }) },
      body: body === undefined ? undefined : JSON.stringify(body)
    });
  } catch {
    throw new ApiError('offline', 'The server did not answer.');
  }
  if (res.status === 502 || res.status === 503 || res.status === 504) throw new ApiError('offline', 'The server did not answer.');
  if (!res.ok) throw new ApiError('server', `HTTP ${res.status}`, String(res.status), Number(res.headers.get('retry-after')) || 0, res.status);
  return (await res.json()) as T;
}
/** How long to wait before asking for a code again: only after a network error, once; never after an answer (429 included). */
export function initiateRetryMs(e: unknown, attempt: number): number | null {
  return e instanceof ApiError && e.kind === 'offline' && attempt < 1 ? 1000 : null;
}
export const quickConnect = {
  enabled: () => qcCall<boolean>('GET', 'QuickConnect/Enabled'),
  initiate: async (): Promise<QcStart> => {
    // Asking again is harmless, but only a lost connection is worth a quiet second try; a 429 means too many codes are open and says so.
    let r: { Code: string; Secret: string };
    for (let attempt = 0; ; attempt++) {
      try {
        r = await qcCall<{ Code: string; Secret: string }>('POST', 'QuickConnect/Initiate');
        break;
      } catch (e) {
        const wait = initiateRetryMs(e, attempt);
        if (wait === null) throw e;
        await new Promise((res) => setTimeout(res, wait));
      }
    }
    return { code: r.Code, secret: r.Secret, startedAt: Date.now() };
  },
  /** true once a signed-in device approved the code. A 404/401 means the code is gone (expired). */
  approved: (secret: string) => qcCall<{ Authenticated: boolean }>('GET', `QuickConnect/Connect?secret=${encodeURIComponent(secret)}`).then((r) => r.Authenticated),
  collect: async (secret: string): Promise<{ token: string; user: QcUser }> => {
    const r = await qcCall<{ AccessToken: string; User: { Id: string; Name: string; Policy?: { IsAdministrator?: boolean } } }>('POST', 'Users/AuthenticateWithQuickConnect', { Secret: secret });
    return { token: r.AccessToken, user: { id: r.User.Id, name: r.User.Name, isAdmin: r.User.Policy?.IsAdministrator === true } };
  }
};
