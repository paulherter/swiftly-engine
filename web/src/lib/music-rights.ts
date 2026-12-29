// Music request rights and quota (server: /admin/music-request-rights and /admin/music-request-quota).
// The bits are the music area's own (REQUEST 1, AUTO_APPROVE 2, MANAGE 4, VIEW 8), not Seerr's.
import { t } from './i18n';
import { limitText, parseLimit } from './requests';

export interface MusicRightsView { perm: number; quotaAlbums: number | null; quotaDays: number; quotaInherit: boolean }

export const MUSIC_RIGHTS = [
  { id: 'request', label: 'Musik anfragen', bit: 1 },
  { id: 'autoApprove', label: 'Automatisch freigeben', bit: 2 },
  { id: 'manage', label: 'Anfragen verwalten', bit: 4 },
  { id: 'view', label: 'Anfragen anderer sehen', bit: 8 }
] as const;

export const MUSIC = { request: 1, autoApprove: 2, manage: 4, view: 8 } as const;
export const musicLimitWord = (r: MusicRightsView): string => (r.quotaInherit ? t('Wie alle') : r.quotaAlbums == null ? t('Kein Limit') : t('Eigenes'));

export const musicHas = (perm: number, bit: number) => (perm & bit) !== 0;
export const musicWith = (perm: number, bit: number, on: boolean) => (on ? perm | bit : perm & ~bit);

export interface MusicForm { perm: number; inherit: boolean; albums: string; days: string }

export function musicForm(r: MusicRightsView): MusicForm {
  return { perm: r.perm, inherit: r.quotaInherit === true, albums: limitText(r.quotaAlbums), days: String(r.quotaDays) };
}

/** Days 1 to 3650 as a whole number, else `undefined`. */
export function parseDays(s: string): number | undefined {
  const n = Number(s.trim());
  return s.trim() !== '' && Number.isInteger(n) && n >= 1 && n <= 3650 ? n : undefined;
}

/** What the sheet sends: only the bits while the limit follows everybody's, else the own limit too. */
export function musicBody(f: MusicForm): { perm: number; quotaInherit: boolean; quotaAlbums?: number | null; quotaDays?: number } | { problem: 'numbers' | 'days' } {
  if (f.inherit) return { perm: f.perm, quotaInherit: true };
  const albums = parseLimit(f.albums);
  if (albums === undefined) return { problem: 'numbers' };
  const days = parseDays(f.days);
  if (days === undefined) return { problem: 'days' };
  return { perm: f.perm, quotaInherit: false, quotaAlbums: albums, quotaDays: days };
}

/** The server default as the request body: `albums` empty = no limit. */
export function musicQuotaBody(albums: string, days: string): { albums: number | null; days: number } | { problem: 'numbers' | 'days' } {
  const a = parseLimit(albums);
  if (a === undefined) return { problem: 'numbers' };
  const d = parseDays(days);
  return d === undefined ? { problem: 'days' } : { albums: a, days: d };
}
