// Requests for music: the one word for each state, everywhere the same and the player's own (App: SeerrMark.swift), and who may do what with one.
import type { MusicRequest, RequestRef } from './api/music';
import { t } from './i18n';
import { ask } from './parts/ask';
import { type Mark, markOf, NOTHING_FOUND, sendNote, type Tone } from './requests';

/** What a page knows of a request; only its own list knows more than the state. */
export type Asked = Pick<RequestRef, 'state'> & Partial<Pick<MusicRequest, 'progress' | 'errorCode'>>;

/** The search is over and brought nothing. The server goes on watching for it. */
export const foundNone = (r: Asked): boolean => r.state === 'processing' && r.errorCode === 'nobody_has_it';

export function askedWord(r: Asked): { text: string; tone: Tone } {
  switch (r.state) {
    case 'pending':
      return { text: t('Wartet auf Freigabe'), tone: 'wait' };
    case 'approved':
    case 'processing':
      if (foundNone(r)) return { text: t('Nichts gefunden'), tone: 'wait' };
      return { text: r.progress === undefined ? t('Angefragt') : t('Angefragt · {n} %', { n: Math.round(r.progress) }), tone: 'run' };
    case 'partially_available':
      return { text: t('Teilweise vorhanden'), tone: 'ok' };
    case 'available':
      return { text: t('Auf deinem Server'), tone: 'ok' };
    case 'declined':
      return { text: t('Abgelehnt'), tone: 'bad' };
    case 'failed':
      return { text: t('Fehlgeschlagen'), tone: 'bad' };
  }
}

const TOOK_ANOTHER = 'Lidarr hat eine andere Fassung einsortiert.';
/** Why nothing comes, for the line under the title. A file that was not the song says which kind it was (engine-requests, `song.rs`). */
export function whyNot(r: Asked & Partial<Pick<MusicRequest, 'error'>>): string {
  const e = r.error ?? '';
  // Lidarr has a file for it now and looks for no other one.
  if (r.state === 'processing' && e === `${NOTHING_FOUND} ${TOOK_ANOTHER}`) return t(TOOK_ANOTHER);
  if (r.state === 'processing' && e.startsWith(`${NOTHING_FOUND} `)) return `${t(e.slice(NOTHING_FOUND.length + 1))} ${t('Der Server sucht weiter.')}`;
  if (r.errorCode === 'nobody_has_it') return foundNone(r) ? t('Gerade bietet das niemand an. Der Server sucht weiter.') : t('Gerade bietet das niemand an.');
  return e.startsWith('Der Download hakt') ? sendNote(e) : '';
}

/** The same on a tile, in the short words the films have there. */
export const askedMark = (r: Asked): Mark => (foundNone(r) ? { text: t('nichts gefunden'), tone: 'wait' } : markOf({ state: r.state, progress: r.progress }));

type Row = Pick<MusicRequest, 'state' | 'userId' | 'errorCode'>;
export type Who = { id?: string; manage?: boolean };
const here = (r: Row) => r.state === 'available' || r.state === 'partially_available';
/** The own one as long as nothing of it is here; who manages also what others wait for (`check_delete` in engine-requests). */
export const mayTakeBack = (r: Row, who: Who): boolean => (r.userId === who.id ? !here(r) : !!who.manage && ['pending', 'approved', 'processing'].includes(r.state)) || (!!who.manage && r.state === 'partially_available');
/** What is over is only taken off the list. */
export const takeBackWord = (r: Row): string => (r.state === 'declined' || r.state === 'failed' ? t('Entfernen') : t('Zurückziehen'));
/** Something may be loading: that is asked about first. */
export const sureToTakeBack = async (r: Row): Promise<boolean> => r.state !== 'processing' || foundNone(r) || (await ask(t('Anfrage zurückziehen?'), t('Zurückziehen'), { text: t('Was davon gerade lädt, wird abgebrochen.') }));
/** A single song never comes on a server that brings whole albums. */
export const maySearchAgain = (r: Row, who: Who): boolean => !!who.manage && (foundNone(r) || (r.state === 'failed' && r.errorCode !== 'no_single_songs'));
