// "Löschen anfragen": somebody asks for a title to be deleted, an administrator says yes or no (docs/API.md, `/requests/deletions`).
import { ApiError } from './api/core';
import { errorText } from './api/error-text';
import type { Deletion } from './api/types';
import { t } from './i18n';
import type { AskedPerson } from './request-cards';
import type { Tone } from './requests';

/** Where it stands, in the words of a card. */
export function deletionWord(d: Pick<Deletion, 'state'>): { text: string; tone: Tone } {
  switch (d.state) {
    case 'open': return { text: t('Löschen angefragt'), tone: 'wait' };
    case 'deleted': return { text: t('Gelöscht'), tone: 'ok' };
    case 'declined': return { text: t('Bleibt da'), tone: 'bad' };
    default: return { text: t('Zurückgezogen'), tone: 'wait' };
  }
}
/** Artist, album, song: music has other words and pictures. */
export const isMusic = (d: Pick<Deletion, 'kind'>): boolean => d.kind === 'artist' || d.kind === 'album' || d.kind === 'track';
/** What it is, under its title. */
export const musicWhat = (d: Pick<Deletion, 'kind' | 'artist'>): string => [d.kind === 'artist' ? t('Künstler') : d.kind === 'album' ? t('Album') : t('Song'), d.artist].filter(Boolean).join(' · ');
export const deletionPeople = (d: Deletion): AskedPerson[] => (d.people ?? []).map((p) => ({ id: p.userId, name: p.userName, picture: p.hasAvatar }));

/** The two rows of the requests page: what waits for who decides, and the rest, newest first. Taken back is over. */
export function deletionRows(l: Deletion[], manage: boolean): { waiting: Deletion[]; latest: Deletion[] } {
  const once = [...new Map(l.map((d) => [d.id, d])).values()].filter((d) => d.state !== 'withdrawn').sort((a, b) => b.updatedAt - a.updatedAt);
  const waits = (d: Deletion) => manage && d.state === 'open';
  return { waiting: once.filter(waits), latest: once.filter((d) => !waits(d)) };
}

/** Somebody else was faster, or it is being deleted: what stands there is no longer so. */
export const isOver = (e: unknown): boolean => e instanceof ApiError && (e.status === 404 || e.status === 400);
export const deletionError = (e: unknown): string => (isOver(e) ? t('Das hat sich inzwischen geändert.') : errorText(e));
