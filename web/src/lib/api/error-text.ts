// One place that turns a failed call into a German line. The server's own message is a developer
// note in English (lowercase) unless it is a full sentence for people (starts upper case): only
// those pass through, on an English page in English (i18n/said.ts). Every screen shows `errorText(e)`, never `e.message`.
import { ApiError } from './core';
import { t } from '../i18n';

/** Somebody asked for the same a moment before. Nothing to try again: the page only has to show it. */
export const ALREADY_REQUESTED = 'E534';

const PLAIN = () => t('Das hat nicht geklappt. Versuch es noch mal.');

export function errorText(e: unknown): string {
  if (!(e instanceof ApiError)) return PLAIN();
  if (e.kind === 'offline') return t('Server antwortet nicht');
  if (e.kind === 'unauthorized') return t('Melde dich bitte neu an.');
  switch (e.code) {
    case 'rate_limited':
      return t('Zu viele Versuche. Warte kurz und versuch es noch mal.');
    case 'overloaded':
      return t('Der Server ist gerade ausgelastet. Gleich geht es wieder.');
    case 'not_found':
      return t('Das gibt es nicht mehr.');
    case 'forbidden':
      if (!startsUpper(e.message)) return t('Das darfst du nicht.');
      break;
    case 'invalid_request':
      if (e.number === ALREADY_REQUESTED) return t('Das ist schon angefragt.');
      // The notes a person causes with what they typed.
      if (/a (user|library) with this name exists/.test(e.message)) return t('Diesen Namen gibt es schon.');
      if (/needs a password first/.test(e.message)) return t('Die Person braucht erst ein Passwort.');
      if (/this is not a TMDB key/.test(e.message)) return t('Das ist kein TMDB-Schlüssel.');
      // A connection: the saved key counts only for the saved address, and a folder has to be mounted into the server.
      if (/enter the API key/.test(e.message)) return t('Für eine andere Adresse brauchst du auch den Schlüssel.');
      if (/can not see this folder/.test(e.message)) return t('Den Ordner kann der Server nicht lesen.');
      if (/this address can not be/.test(e.message)) return t('Die Adresse ist nicht erlaubt');
      if (/not a valid address|use http:/.test(e.message)) return t('Die Adresse beginnt mit http:// oder https://.');
      break;
    case 'music_not_set_up':
      return t('Musik-Anfragen sind auf diesem Server nicht eingerichtet.');
    case 'music_folder_read_only':
      return t('Der Musikordner ist schreibgeschützt.');
    case 'external_failed':
      // The server names the service (TMDB, Seerr, ...) in its sentence.
      if (!startsUpper(e.message)) return t('Ein Dienst, den der Server braucht, antwortet nicht.');
      break;
  }
  return startsUpper(e.message) ? said(e.message) : PLAIN();
}

/** What the server says about a service, with its name or a number in it: the words around them are in the table. */
const ABOUT = ['Der Dienst antwortet mit Fehler {code}.', '{name} antwortet mit Fehler {code}.', '{name} antwortet nicht.', '{name} lehnt den Schlüssel ab.', 'Unter dieser Adresse antwortet kein {name}.', 'Die Antwort passt nicht zu {name}. Stimmt die Adresse?', '{name}: Die Adresse leitet weiter. Trag die Zieladresse direkt ein.'].map(
  (text) => ({ text, re: new RegExp(`^${text.replace(/[.?]/g, '\\$&').replace('{name}', '(?<name>\\w+)').replace('{code}', '(?<code>\\d+)')}$`) })
);
export function said(m: string): string {
  const exact = t(m);
  if (exact !== m) return exact;
  for (const { text, re } of ABOUT) {
    const hit = re.exec(m);
    if (hit) return t(text, hit.groups);
  }
  return m;
}

/** A sentence written for people starts with a capital letter; a developer note does not. "HTTP 500" stands in for an answer without words. */
function startsUpper(m: string): boolean {
  if (/^HTTP \d+$/.test(m)) return false;
  const c = m.trim().charAt(0);
  return c !== '' && c !== c.toLowerCase();
}
