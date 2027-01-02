import { ApiError } from './api/core';
import type { MissingSong, RequestGroup, UnsureSong } from './api/playlists';
import { t } from './i18n';
import { ask } from './parts/ask';
import type { Tone } from './requests';

/** The letters of a file somebody picked. Spotify, Exportify and TuneMyMusic write UTF-8; Excel and old players do not. */
export function decoded(bytes: ArrayBuffer): string {
  const b = new Uint8Array(bytes);
  const of = (kind: string, fatal = false) => new TextDecoder(kind, { fatal }).decode(b);
  if (b[0] === 0xff && b[1] === 0xfe) return of('utf-16le');
  if (b[0] === 0xfe && b[1] === 0xff) return of('utf-16be');
  try {
    return of('utf-8', true);
  } catch {
    return of('windows-1252');
  }
}

/** The server takes no larger file. */
export const FILE_MAX = 12 * 1024 * 1024;

const TURNS = 6;
/** The server reads one file per person at a time: while it is busy with another one this waits and asks again, as long as somebody is `here`. */
export async function inTurn<T>(send: () => Promise<T>, here: () => boolean, wait = (ms: number) => new Promise<void>((r) => setTimeout(r, ms))): Promise<T> {
  for (let n = 1; ; n++) {
    try {
      return await send();
    } catch (e) {
      if (!(e instanceof ApiError) || e.code !== 'rate_limited' || !here()) throw e;
      if (n === TURNS) throw new ApiError('server', e.message, 'overloaded', e.retryAfter, e.status);
      await wait(Math.min(5, Math.max(1, e.retryAfter)) * 1000);
      if (!here()) throw e;
    }
  }
}

/** What an unsure song becomes without a word of the person. */
export const suggested = (u: UnsureSong): string => (u.likely && u.options[0] ? u.options[0].id : 'missing');

/** How many songs the playlist gets and how many stay missing, with what the person decided. `adding`: only what is new. */
export function counted(p: { found: number; missing: number }, unsure: UnsureSong[], picks: Record<string, string>, adding: boolean): { found: number; missing: number } {
  let { found, missing } = p;
  for (const u of unsure) {
    if (adding && !u.isNew) continue;
    const to = picks[u.index] ?? suggested(u);
    if (to === 'missing') missing++;
    else if (to !== 'out') found++;
  }
  return { found, missing };
}

/** The rows of a playlist with its missing songs in their place. `more`: the list goes on behind the songs that are loaded. */
export function placed(songs: number, missing: MissingSong[], more: boolean): ({ at: number } | { gone: MissingSong })[] {
  const out: ({ at: number } | { gone: MissingSong })[] = [];
  let next = 0;
  for (let at = 0; at <= songs; at++) {
    if (at === songs && more) break;
    while (next < missing.length && missing[next].before <= at) out.push({ gone: missing[next++] });
    if (at < songs) out.push({ at });
  }
  // A song was taken out a moment ago: what stood behind it still has a place.
  if (!more) for (; next < missing.length; next++) out.push({ gone: missing[next] });
  return out;
}

export const missingWord = (m: Pick<MissingSong, 'state'>): string => ({ missing: t('Fehlt'), waiting: t('Wartet'), coming: t('Wird gesucht'), notFound: t('Nicht gefunden'), failed: t('Fehlgeschlagen') })[m.state];

/** How the request for a whole playlist stands. */
export function groupWord(g: RequestGroup): { text: string; tone: Tone } {
  if (g.state === 'pending') return { text: t('Wartet auf Freigabe'), tone: 'wait' };
  if (g.state === 'declined') return { text: t('Abgelehnt'), tone: 'bad' };
  if (g.held === 'limit') return { text: t('Limit erreicht'), tone: 'wait' };
  if (g.held === 'service') return { text: t('Pausiert'), tone: 'wait' };
  if (g.waiting + g.coming > 0) return { text: t('{n} von {all}', { n: g.here, all: g.total }), tone: 'run' };
  return g.here === g.total ? { text: t('Auf deinem Server'), tone: 'ok' } : { text: t('{n} von {all}', { n: g.here, all: g.total }), tone: 'wait' };
}

/** Something may be loading: that is asked about first. */
export const sureToCancel = async (g: RequestGroup): Promise<boolean> => !g.coming || (await ask(t('Anfrage zurückziehen?'), t('Zurückziehen'), { text: t('Was davon gerade lädt, wird abgebrochen.') }));
