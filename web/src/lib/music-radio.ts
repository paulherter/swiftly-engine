// The radio rules as plain values: when the queue asks for more, what it tells the server was played lately, and which new
// songs are really new. No network in here (the player does that), so every rule is testable.
import { songCount } from './music-library-rules';
import type { MixCard, TrackRow } from './api/music';
import type { Queue } from './music-queue';
import { t } from './i18n';

/** Songs per batch the server sends. */
export const RADIO_BATCH = 40;
/** Fewer upcoming songs than this and the radio asks for more. */
export const RADIO_LOW = 5;
/** How far back "played lately" reaches (songs of the queue). */
export const RADIO_BACK = 200;

/** A radio wants more when few songs are left and no ask is on the way. */
export const radioWants = (q: Queue, busy: boolean): boolean => !busy && q.position !== null && q.entries.length - 1 - q.position < RADIO_LOW;

/** The ids of the last songs of the queue (played and upcoming): the server must not repeat them. */
export const radioExclude = (q: Queue): string[] => q.entries.slice(-RADIO_BACK).map((e) => e.track.id);

/** What the server sent minus what already stands in the queue's recent part, and minus doubles in the batch itself. */
export function radioFresh(q: Queue, got: TrackRow[]): TrackRow[] {
  const seen = new Set(radioExclude(q));
  const out: TrackRow[] = [];
  for (const tr of got) {
    if (seen.has(tr.id)) continue;
    seen.add(tr.id);
    out.push(tr);
  }
  return out;
}

/** The name on a mix card. */
export function mixName(m: Pick<MixCard, 'kind' | 'genre' | 'artist' | 'decade'>): string {
  if (m.kind === 'favourites') return t('Deine Favoriten');
  if (m.kind === 'rediscover') return t('Wiederentdecken');
  if (m.kind === 'new') return t('Neu bei dir');
  if (m.kind === 'weekly') return t('Wochen-Tipps');
  if (m.kind === 'artist') return t('Mix: {artist}', { artist: m.artist ?? '' });
  if (m.kind === 'decade') return t('Die {decade}er', { decade: String((m.decade ?? 0) % 100).padStart(2, '0') });
  return t('{genre} Mix', { genre: m.genre ?? '' });
}

export function mixSub(m: Pick<MixCard, 'kind' | 'trackCount'>): string {
  const n = songCount(m.trackCount);
  if (m.kind === 'rediscover') return `${t('Lange nicht gehört')} · ${n}`;
  if (m.kind === 'weekly') return `${t('Neu für dich')} · ${n}`;
  return n;
}

/** "Radio starten" on a genre page: only when the page has a genre and that genre holds albums (the server plays their tracks). */
export const genreRadioShown = (genre: string, albumTotal: number): boolean => genre !== '' && albumTotal > 0;
