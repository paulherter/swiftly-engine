// Connecting an existing Seerr: the test button and the save as one state.
import { ApiError } from '../api/core';
import type { SeerrTest } from '../api/import';

/** Seerr works, but still points at the old Jellyfin. `fixUrl` is the address to put into Seerr, if the server gave one. */
export interface OldJellyfin { fixUrl?: string }

export type Seerr =
  | { kind: 'idle' }
  | { kind: 'testing' }
  | { kind: 'ok'; version?: string; old?: OldJellyfin }
  | { kind: 'bad'; reason: 'unreachable' | 'key' | 'url' | 'unknown' }
  | { kind: 'offline' }
  | { kind: 'saving'; version?: string; old?: OldJellyfin }
  | { kind: 'saved' };

/** A name with a port ("jellyfin:8096") or an address at home, typed without http://. */
const HOME = /^(?:[a-z0-9_-]+:\d+|(?:(?:10|127)(?:\.\d{1,3}){3}|192\.168(?:\.\d{1,3}){2}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d{1,3}){2}|[a-z0-9.-]+\.(?:local|lan|home|internal|fritz\.box))(?::\d+)?)(?:\/\S*)?$/i;
/** http(s) only; the server blocks link-local and metadata addresses itself (SSRF guard). Out on the net the person says whether it is http or https: a key goes along. */
export function cleanUrl(raw: string): string | null {
  const typed = raw.trim().replace(/\/+$/, '');
  const v = HOME.test(typed) ? `http://${typed}` : typed;
  try {
    const u = new URL(v);
    return u.protocol === 'http:' || u.protocol === 'https:' ? v : null;
  } catch {
    return null;
  }
}
/** Without https a key goes over the net for anybody to read: said before it is sent. */
export const isOpen = (url: string) => url.toLowerCase().startsWith('http://');
export const canTest = (s: Seerr, url: string, key: string) => s.kind !== 'testing' && s.kind !== 'saving' && cleanUrl(url) !== null && key.trim().length > 0;
export const canSaveSeerr = (s: Seerr) => s.kind === 'ok';
export const oldJellyfinOf = (r: SeerrTest): OldJellyfin | undefined =>
  r.hint === 'old_jellyfin' || r.pointsAtOldJellyfin ? (r.fixUrl ? { fixUrl: r.fixUrl } : {}) : undefined;
export const afterTest = (r: SeerrTest): Seerr => (r.ok ? { kind: 'ok', version: r.version, old: oldJellyfinOf(r) } : { kind: 'bad', reason: r.reason ?? 'unknown' });
export const afterError = (e: unknown): Seerr => (e instanceof ApiError && e.kind === 'offline' ? { kind: 'offline' } : { kind: 'bad', reason: 'unknown' });
/** Editing the fields after a result makes the result stale. */
export const edited = (s: Seerr): Seerr => (s.kind === 'testing' || s.kind === 'saving' ? s : { kind: 'idle' });
