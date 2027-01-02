// Transport shared by every API module: base address, CSRF header, errors, query strings.
import { starting } from '../state/starting.svelte';

/** Older versions kept the token in localStorage; it is gone for good now (the session is an HttpOnly cookie). */
try {
  localStorage.removeItem('swiftly.token');
} catch {
  /* no storage */
}

/** Why a call failed. `offline` = the server did not answer; `unauthorized` = sign in again. */
export class ApiError extends Error {
  constructor(
    public kind: 'offline' | 'unauthorized' | 'server',
    message: string,
    public code = '',
    /** Seconds the server asked to wait (Retry-After) when it was busy; 0 otherwise. */
    public retryAfter = 0,
    /** The HTTP status of an answer (0 when there was none). */
    public status = 0,
    /** What the sentence names (a service, a file), beside its code. */
    public values: Record<string, unknown> | null = null,
    /** `E512`: what a person looks up (docs/error-codes.json); empty from an older server. */
    public number = '',
    /** false: the website has no page for this number */
    public numberPage = true
  ) {
    super(message);
  }
}

/** `E512`, and whether the website has a page for it (then it is a link). */
export type ErrorNumber = { id: string; page: boolean };
/** The number of a failed call, where the server gave one. */
export const numberOf = (e: unknown): ErrorNumber | undefined => (e instanceof ApiError && e.number ? { id: e.number, page: e.numberPage } : undefined);

/** The engine can sit under a prefix: the app lives at `<prefix>/web/`, the API at `<prefix>/swiftly/v1/`. */
export function root(): string {
  return new URL('..', new URL('./', location.href)).href;
}
export const api = (path: string) => new URL(`swiftly/v1${path}`, root()).href;

/** The CSRF value the server put in a script-readable cookie at sign-in; it goes back in a header on every write. */
export function csrf(): string {
  const m = /(?:^|;\s*)swiftly_csrf=([^;]+)/.exec(document.cookie);
  return m ? decodeURIComponent(m[1]) : '';
}
export const auth = {
  onUnauthorized: () => {}
};

/** Something was changed on the server from here (routes/+layout.svelte listens). */
export const writes = { heard: () => {}, /** counts them, begun and answered: what was read before one is known to be old */ n: 0 };

/** How long to wait before asking again after a 429 on a read (a few reloads at once): the server's Retry-After, kept between 1 and 4 s, twice at most; null = give up. */
export function quietRetryMs(status: number, method: string, retryAfterSecs: number, attempt: number): number | null {
  if (status !== 429 || attempt >= 2 || (method !== 'GET' && method !== 'HEAD')) return null;
  return Math.min(4, Math.max(1, retryAfterSecs || 1)) * 1000;
}

export async function call<T>(method: string, path: string, body?: unknown, extra: Record<string, string> = {}, signal?: AbortSignal, keepalive = false): Promise<T> {
  for (let attempt = 0; ; attempt++) {
    try {
      return await callOnce<T>(method, path, body, extra, signal, keepalive);
    } catch (e) {
      const wait = e instanceof ApiError && e.status === 429 ? quietRetryMs(429, method, e.retryAfter, attempt) : null;
      if (wait === null || signal?.aborted) throw e;
      await new Promise((r) => setTimeout(r, wait));
    }
  }
}

const running = new Map<string, Promise<unknown>>();
function wrote(): void {
  writes.n++;
  running.clear();
}
/** A read that several parts of a page ask for at the same moment (the bar, the page, the side bar): one request, one answer for all.
 *  Only while it is on its way (`keepMs`: and so long after), and never across a write: what is asked after a change gets an answer of
 *  its own. */
export function together<T>(path: string, keepMs = 0): Promise<T> {
  const on = running.get(path) as Promise<T> | undefined;
  if (on) return on;
  const p: Promise<T> = call<T>('GET', path);
  const over = () => void (running.get(path) === p && running.delete(path));
  p.then(() => (keepMs ? setTimeout(over, keepMs) : over()), over);
  running.set(path, p);
  return p;
}

async function callOnce<T>(method: string, path: string, body?: unknown, extra: Record<string, string> = {}, signal?: AbortSignal, keepalive = false): Promise<T> {
  let res: Response;
  const writing = method !== 'GET' && method !== 'HEAD';
  if (writing) wrote();
  try {
    res = await fetch(api(path), {
      method,
      headers: {
        ...(body === undefined ? {} : { 'content-type': 'application/json' }),
        ...(method === 'GET' || method === 'HEAD' ? {} : { 'x-csrf-token': csrf() }),
        ...extra
      },
      credentials: 'same-origin',
      signal,
      keepalive,
      body: body === undefined ? undefined : JSON.stringify(body)
    });
  } catch (e) {
    if (signal?.aborted) throw e;
    starting.on = false;
    throw new ApiError('offline', 'The server did not answer.');
  }
  if (res.status !== 503) starting.on = false;
  if (res.status === 401 && path !== '/auth/login') {
    auth.onUnauthorized();
    throw new ApiError('unauthorized', 'Signed out.', 'unauthorized');
  }
  if (!res.ok) {
    const e = (await res.json().catch(() => null)) as { code?: string; message?: string; values?: Record<string, unknown> | null; number?: string | null; numberPage?: boolean } | null;
    const wait = Number(res.headers.get('retry-after')) || 0;
    if (res.status === 503) starting.on = e?.code === 'starting';
    // A gateway answering for a dead engine is the same as no answer; the engine saying that somebody else did not answer, or that a media folder is away (`offline`), is one.
    const other = e?.code === 'external_failed' || e?.code === 'tuner_busy' || e?.code === 'offline';
    if (!other && (res.status === 502 || res.status === 503 || res.status === 504)) throw new ApiError('offline', 'The server did not answer.', e?.code ?? '', wait, res.status);
    throw new ApiError('server', e?.message ?? `HTTP ${res.status}`, e?.code ?? '', wait, res.status, e?.values ?? null, e?.number ?? '', e?.numberPage !== false);
  }
  if (writing) {
    wrote();
    writes.heard();
  }
  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

/** `call` for what ends something on the server: it still goes out when the page closes under it. */
export const callToTheEnd = <T>(method: string, path: string, body?: unknown) => call<T>(method, path, body, {}, undefined, true);

/** A write that still goes out while the page closes (keepalive); no answer is read. Cookie and CSRF header work as in `call`. */
export function sendKeepalive(method: string, path: string, body: unknown): void {
  wrote();
  try {
    void fetch(api(path), {
      method,
      keepalive: true,
      headers: { 'content-type': 'application/json', 'x-csrf-token': csrf() },
      credentials: 'same-origin',
      body: JSON.stringify(body)
    }).catch(() => {});
  } catch {
    /* the page is gone anyway */
  }
}

/** A file as the body, as it is. */
export async function sendFile<T>(method: 'PUT' | 'POST', path: string, file: File): Promise<T> {
  let res: Response;
  try {
    res = await fetch(api(path), { method, headers: { 'x-csrf-token': csrf(), 'content-type': file.type || 'application/octet-stream' }, credentials: 'same-origin', body: file });
  } catch {
    throw new ApiError('offline', 'The server did not answer.');
  }
  if (res.status === 401) throw new ApiError('unauthorized', 'Signed out.', 'unauthorized');
  const body = (await res.json().catch(() => null)) as (T & { code?: string; message?: string }) | null;
  if (!res.ok) throw new ApiError('server', body?.message ?? `HTTP ${res.status}`, body?.code ?? '', 0, res.status);
  return body as T;
}
export function qs(q: object): string {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(q)) if (v !== undefined && v !== '') p.set(k, String(v));
  const s = p.toString();
  return s ? `?${s}` : '';
}

/** A playable address of the engine (signed, relative to the server root). */
export function engineUrl(path: string): string {
  return new URL(path.replace(/^\//, ''), root()).href;
}

// Used when localStorage is unavailable: one random id per page load, never a shared constant
// (a shared id made a second browser of the same person replace the first one's session).
let memoryDeviceId: string | undefined;

// crypto.randomUUID exists only in secure contexts (https, localhost); a NAS on plain http has only
// getRandomValues, and a throw here broke every sign-in.
function randomId(): string {
  const b = crypto.getRandomValues(new Uint8Array(16));
  return Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
}

export function deviceId(): string {
  try {
    let d = localStorage.getItem('swiftly.device');
    if (!d) {
      d = randomId();
      localStorage.setItem('swiftly.device', d);
    }
    return d;
  } catch {
    return (memoryDeviceId ??= randomId());
  }
}
