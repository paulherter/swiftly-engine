// Display rules for the music pages. What is playable, lossless or sorted is decided by the server (fields `format`,
// `canPlayInBrowser`, `sorts`); this file only turns those fields into words and lines.
import type { AlbumCard, AlbumPage, AudioPlan, TrackFormat, TrackRow } from './api/music';
import { duration } from './format';
import { t } from './i18n';
import { songCount } from './music-library-rules';

/** m:ss, or h:mm:ss from an hour on; empty when unknown. */
export function clock(ms: number | undefined | null): string {
  if (ms == null || !Number.isFinite(ms) || ms < 0) return '';
  const s = Math.floor(ms / 1000);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = String(s % 60).padStart(2, '0');
  return h > 0 ? `${h}:${String(m).padStart(2, '0')}:${sec}` : `${m}:${sec}`;
}

/** "Indie · 2024 · 11 Titel · 43 Min." */
export function albumMeta(p: Pick<AlbumPage, 'genres' | 'trackCount' | 'totalDurationMs'> & { album: Pick<AlbumCard, 'year'> }): string {
  const n = p.trackCount;
  return [p.genres[0], p.album.year, n === 1 ? t('1 Titel') : t('{n} Titel', { n }), duration(p.totalDurationMs)].filter(Boolean).join(' · ');
}

/** "2024 · 11 Songs · 43 Min." under the name of an album. */
export const albumFacts = (p: Pick<AlbumPage, 'trackCount' | 'totalDurationMs'> & { album: Pick<AlbumCard, 'year'> }): string =>
  [p.album.year, songCount(p.trackCount), duration(p.totalDurationMs)].filter(Boolean).join(' · ');

/** "3 Alben" / "1 Album" */
export const albumCount = (n: number) => (n === 1 ? t('1 Album') : t('{n} Alben', { n }));

/** The grey badge of a file: "FLAC", "MP3 320". Neutral, never coloured. */
export function formatBadge(f: TrackFormat | undefined): string {
  if (!f) return '';
  const name = (f.codec || f.container || '').toUpperCase();
  if (!name) return '';
  return !f.lossless && f.bitrateKbps ? `${name} ${Math.round(f.bitrateKbps)}` : name;
}

/** Whether a row can be started in this browser. `limited` may work (the plan call then decides). */
export const playable = (tr: Pick<TrackRow, 'format'>) => tr.format?.browserSupport !== 'none';

/** The second line of a track row: its own artist when it is not the album's artist. */
export function trackArtistLine(tr: Pick<TrackRow, 'artist' | 'albumArtist'>, albumArtist?: string): string {
  const base = albumArtist ?? tr.albumArtist?.name;
  return tr.artist && tr.artist.name !== base ? tr.artist.name : '';
}

/** The artist name of a track as text: its own artist, else the album artist. */
export const trackArtist = (tr: Pick<TrackRow, 'artist' | 'albumArtist'>): string => tr.artist?.name ?? tr.albumArtist?.name ?? '';

/** The sentence for a track the browser cannot play: the server's own message, else a plain one. */
export function refusal(plan: Pick<AudioPlan, 'message'> | undefined, tr?: Pick<TrackRow, 'format'>): string {
  if (plan?.message) return plan.message;
  const f = tr?.format;
  return f ? t('{format} spielt dieser Browser nicht.', { format: formatBadge(f) || f.container.toUpperCase() }) : t('Dieser Browser spielt das nicht.');
}

/** What the row says when the file cannot be played here (no browser support). */
export const unplayableNote = (tr: Pick<TrackRow, 'format'>) => (tr.format?.browserSupport === 'none' ? t('{format} spielt dieser Browser nicht.', { format: formatBadge(tr.format) }) : '');

/** The letter in a picture-less circle: the first letter of the name (the design shows K and S). */
export function initials(name: string): string {
  return (Array.from(name.trim())[0] ?? '?').toUpperCase();
}

/** Whole discs only when the album has more than one (one disc needs no heading). */
export function discGroups(tracks: TrackRow[], discCount: number): { disc: number | null; tracks: TrackRow[] }[] {
  if (discCount <= 1) return [{ disc: null, tracks }];
  const by = new Map<number, TrackRow[]>();
  for (const tr of tracks) by.set(tr.discNumber, [...(by.get(tr.discNumber) ?? []), tr]);
  return [...by.entries()].sort((a, b) => a[0] - b[0]).map(([disc, list]) => ({ disc, tracks: list }));
}

/** "13. September 2024" from an ISO date ("2024-09-13" or only a year/month). */
export function releaseDate(iso: string, lang: string): string {
  const m = /^(\d{4})(?:-(\d{2}))?(?:-(\d{2}))?/.exec(iso);
  if (!m) return iso;
  if (!m[2]) return m[1];
  const d = new Date(Date.UTC(+m[1], +m[2] - 1, m[3] ? +m[3] : 1));
  return new Intl.DateTimeFormat(lang, m[3] ? { dateStyle: 'long', timeZone: 'UTC' } : { year: 'numeric', month: 'long', timeZone: 'UTC' }).format(d);
}

/** "Album", "EP", "Single" from MusicBrainz's primary type; empty for unknown. */
export function releaseType(primary: string | undefined): string {
  switch ((primary ?? '').toLowerCase()) {
    case 'album':
      return t('Album');
    case 'ep':
      return 'EP';
    case 'single':
      return t('Single');
    default:
      return '';
  }
}

/** A search word is worth sending to MusicBrainz at 2 to 100 characters. */
export const wishQueryOk = (q: string) => q.trim().length >= 2 && q.trim().length <= 100;

/** The highlight moves on this much before a line starts (the Swiftly Music app's lead). */
export const LYRIC_LEAD_MS = 200;

/** The index of the line sung at `ms`: the last line whose start is reached (with the lead); -1 before the first. Binary search, lines in time order. */
export function lyricIndexAt(starts: readonly (number | undefined)[], ms: number): number {
  const at = ms + LYRIC_LEAD_MS;
  let lo = 0;
  let hi = starts.length - 1;
  let found = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if ((starts[mid] ?? Infinity) <= at) {
      found = mid;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  return found;
}
