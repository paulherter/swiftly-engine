// Rules for the subtitle screens: which languages the search offers and how the server's English errors read in German.
import { ApiError } from './api/core';
import { count } from './format';
import { t } from './i18n';

/** Search languages: the code OpenSubtitles takes and the German name. */
export const SUB_LANGS: { code: string; name: string }[] = [
  { code: 'de', name: 'Deutsch' },
  { code: 'en', name: 'Englisch' },
  { code: 'fr', name: 'Französisch' },
  { code: 'es', name: 'Spanisch' },
  { code: 'it', name: 'Italienisch' },
  { code: 'tr', name: 'Türkisch' },
  { code: 'pl', name: 'Polnisch' },
  { code: 'ja', name: 'Japanisch' }
];
export const subLangName = (code: string): string => SUB_LANGS.find((l) => l.code === code.slice(0, 2).toLowerCase())?.name ?? code.toUpperCase();

const KNOWN: [RegExp, string][] = [
  [/download limit for today/i, 'Das Limit für heute bei OpenSubtitles ist aufgebraucht. Morgen geht es wieder.'],
  [/refused the api key/i, 'OpenSubtitles mag den Schlüssel nicht. Nimm den API-Schlüssel aus deinem Profil auf opensubtitles.com unter „API consumers“, kein Anmelde-Token.'],
  [/refused the login/i, 'OpenSubtitles mag Name oder Passwort nicht. Prüf beides noch mal.'],
  [/too many requests/i, 'OpenSubtitles bittet gerade um Pause. Versuch es gleich noch mal.'],
  [/did not answer in time|could not connect|connection to opensubtitles/i, 'OpenSubtitles antwortet nicht. Versuch es gleich noch mal.'],
  [/is off: an administrator/i, 'Untertitel-Suche ist aus. Trag in den Einstellungen unter Mediatheken bei Untertitel einen Schlüssel ein.'],
  [/unusual character in the api key/i, 'Im Schlüssel steckt ein Zeichen, das nicht geht. Kopier ihn noch mal.'],
  [/user name and the password together/i, 'Trag Name und Passwort zusammen ein, oder keins von beiden.'],
  [/this value is not usable/i, 'Dieser Wert geht nicht. Prüf, ob du alles richtig kopiert hast.'],
  [/enter them again/i, 'Die gespeicherten Angaben sind nicht mehr lesbar. Trag sie noch mal ein.'],
  [/no title or id to search/i, 'Zu diesem Titel gibt es nichts, womit man suchen kann.'],
  [/no subtitle file/i, 'Das ist keine Untertiteldatei.'],
  [/not available on this server/i, 'Untertitel gibt es auf diesem Server nicht.'],
  [/not accept the|not return|not usable|not a subtitle|too large/i, 'OpenSubtitles hat eine Antwort geschickt, die wir nicht lesen können. Versuch einen anderen Treffer.']
];

/** The server's English line as one German line (unknown lines get the plain fallback). */
export function subMessage(message: string): string {
  for (const [re, text] of KNOWN) if (re.test(message)) return t(text);
  return t('Das hat nicht geklappt. Versuch es noch mal.');
}

/** One clear German line for a failed subtitle call. */
export function subError(e: unknown): string {
  if (e instanceof ApiError && e.kind === 'offline') return t('Keine Verbindung. Versuch es gleich noch mal.');
  return subMessage(e instanceof ApiError && e.kind === 'server' ? e.message : '');
}

/** A short line under a search hit: who made it and how many people took it. */
export function hitMeta(h: { author: string | null; downloads: number | null }): string {
  const parts: string[] = [];
  if (h.author) parts.push(h.author);
  if (h.downloads) parts.push(t('{n} mal geladen', { n: count(h.downloads) }));
  return parts.join(' · ');
}
