// The webhooks: which events there are and how the state of one is said.
import type { NotifyTarget } from '../api/admin';
import { t } from '../i18n';

/** Every event with its name, in the order of the page. */
export const eventNames = (): [string, string][] => [
  ['item_added', t('Neue Titel')],
  ['playback_start', t('Wiedergabe startet')],
  ['playback_stop', t('Wiedergabe endet')],
  ['sign_in_failed', t('Anmeldung fehlgeschlagen')],
  ['server_health', t('Problem am Server')],
  ['server_update', t('Server aktualisiert')],
  ['request_pending', t('Neue Anfrage')],
  ['request_approved', t('Anfrage freigegeben')],
  ['request_auto_approved', t('Anfrage automatisch freigegeben')],
  ['request_available', t('Anfrage verfügbar')],
  ['request_declined', t('Anfrage abgelehnt')],
  ['request_failed', t('Anfrage fehlgeschlagen')],
  ['request_auto_requested', t('Automatisch angefragt')],
  ['issue_created', t('Problem gemeldet')],
  ['issue_comment', t('Antwort auf ein Problem')],
  ['issue_resolved', t('Problem gelöst')],
  ['issue_reopened', t('Problem wieder offen')]
];
/** What a new webhook hears about: the server takes none without an event. */
export const FIRST_EVENTS = ['item_added', 'server_health'];

export const eventsLine = (x: Pick<NotifyTarget, 'events'>): string => (x.events.length === 1 ? t('1 Ereignis') : t('{n} Ereignisse', { n: x.events.length }));
/** The events after a switch, in the order of the server; what it has besides stays. */
export const withEvent = (now: string[], event: string, on: boolean): string[] => (on ? [...now.filter((e) => e !== event), event] : now.filter((e) => e !== event));

/** Why a message did not arrive: the server notes it in English (crates/engine-notify/src/send.rs). Nothing for a note this page does not know. */
export function webhookWhy(note: string | null): string {
  if (!note) return '';
  const code = /^answered (\d+)/.exec(note)?.[1];
  if (code) return code.startsWith('3') ? t('Die Adresse leitet weiter. Trag die Zieladresse direkt ein.') : t('Antwortet mit Fehler {code}', { code });
  if (note.startsWith('address refused')) return t('Die Adresse ist nicht erlaubt');
  if (/saved address cannot be read/.test(note)) return t('Trag die Adresse neu ein');
  return /^(timeout|could not connect|network error)/.test(note) ? t('Antwortet nicht') : '';
}
