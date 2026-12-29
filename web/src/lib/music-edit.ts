// Correcting album, track and artist tags by hand (administrators). Only what changed is sent; the server
// keeps the values in the database and locks them, the files are never written.
import type { ItemEdit, TrackEdit } from './api/identify';

export interface TrackForm { id: string; title: string; number: string; disc: string; artist: string }
export interface AlbumForm { title: string; artist: string; year: string; genres: string[]; tracks: TrackForm[] }

/** The year as the server wants it, `undefined` when empty, `null` when it is not a year. */
export function parseYear(v: string): number | undefined | null {
  const s = v.trim();
  if (s === '') return undefined;
  const y = Number(s);
  return Number.isInteger(y) && y >= 1800 && y <= 2200 ? y : null;
}

/** A track or disc number: whole, from `min` up to `max`; `null` when it is not. */
export function parseNo(v: string, min: number, max: number): number | null {
  const s = v.trim();
  if (!/^\d{1,4}$/.test(s)) return null;
  const n = Number(s);
  return n >= min && n <= max ? n : null;
}

export type EditStep = { id: string; edit: ItemEdit };

/** The ONE call an album sheet makes: the album and its changed tracks, saved together (all or nothing). `problem` names the first field that is wrong. */
export function albumSteps(id: string, was: AlbumForm, now: AlbumForm): { steps: EditStep[]; problem?: 'title' | 'artist' | 'year' | 'number' | 'disc' } {
  const steps: EditStep[] = [];
  const album: ItemEdit = {};
  if (now.title.trim() === '') return { steps, problem: 'title' };
  if (now.title.trim() !== was.title) album.title = now.title.trim();
  if (now.artist.trim() === '') return { steps, problem: 'artist' };
  if (now.artist.trim() !== was.artist) album.albumArtist = now.artist.trim();
  const y = parseYear(now.year);
  if (y === null) return { steps, problem: 'year' };
  if (y !== undefined && String(y) !== was.year.trim()) album.year = y;
  if (now.genres.join('\n') !== was.genres.join('\n')) album.genres = now.genres;
  const tracks: TrackEdit[] = [];
  for (const tr of now.tracks) {
    const old = was.tracks.find((x) => x.id === tr.id);
    if (!old) continue;
    const edit: Omit<TrackEdit, 'id'> = {};
    if (tr.title.trim() === '') return { steps, problem: 'title' };
    if (tr.title.trim() !== old.title) edit.title = tr.title.trim();
    if (tr.number.trim() !== old.number.trim()) {
      const n = parseNo(tr.number, 0, 9999);
      if (n === null) return { steps, problem: 'number' };
      edit.trackNumber = n;
    }
    if (tr.disc.trim() !== old.disc.trim()) {
      const d = parseNo(tr.disc, 1, 99);
      if (d === null) return { steps, problem: 'disc' };
      edit.disc = d;
    }
    if (tr.artist.trim() !== old.artist.trim()) edit.trackArtist = tr.artist.trim();
    if (Object.keys(edit).length > 0) tracks.push({ id: tr.id, ...edit });
  }
  if (Object.keys(album).length > 0 || tracks.length > 0) steps.push({ id, edit: tracks.length > 0 ? { ...album, tracks } : album });
  return { steps };
}

/** The one call an artist sheet makes (name and genres). */
export function artistSteps(id: string, was: { name: string; genres: string[] }, now: { name: string; genres: string[] }): { steps: EditStep[]; problem?: 'title' } {
  if (now.name.trim() === '') return { steps: [], problem: 'title' };
  const edit: ItemEdit = {};
  if (now.name.trim() !== was.name) edit.title = now.name.trim();
  if (now.genres.join('\n') !== was.genres.join('\n')) edit.genres = now.genres;
  return { steps: Object.keys(edit).length > 0 ? [{ id, edit }] : [] };
}
