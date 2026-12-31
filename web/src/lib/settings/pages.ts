// The settings as one list: what stands on the left, what a page is called, who may see it, and which rows the search finds.
// The list, the search and the address bar all read this, so nobody finds a page they may not open.
import { t } from '../i18n';
import type { SignName } from '../parts/Sign.svelte';
import { features } from '../state/features.svelte';
import { musicFlag } from '../state/music.svelte';
import { requestsFlag } from '../state/requests.svelte';
import { session } from '../state/session.svelte';
import { noticeGroups } from './notice-rules';
import { place } from './place.svelte';

export type SettingsPage = {
  /** below /settings, as in the folder src/routes/settings */
  path: string;
  title: string;
  /** a row of the list on the left; without it the page hangs under the one its path starts with */
  n?: SignName;
  /** only for administrators */
  server?: boolean;
  /** false: the page is not there now (a feature that is off) */
  there?: boolean;
  /** false: it opens, but the search does not name it (a connection that is switched off or not there) */
  found?: boolean;
  /** the names of its rows, as they stand on the page: what the search finds */
  rows: string[];
  /** other names people look for (the one of before): the search finds the page by them */
  also?: string[];
  /** the page as it was, with a head of its own */
  old?: boolean;
};

/** Every page, in the order of the list. */
export const allPages = (): SettingsPage[] => [
  { path: 'account', title: t('Konto'), rows: [t('Profilbild'), t('Passwort ändern'), t('PIN'), t('Gerät verbinden'), t('Profil wechseln'), t('Abmelden')] },
  { path: 'account/devices', title: t('Angemeldete Geräte'), rows: [] },
  { path: 'home', title: t('Aussehen'), n: 'home', rows: [t('Sprache'), t('Startseite')] },
  { path: 'playback', title: t('Wiedergabe'), n: 'playO', rows: [t('Sprache'), t('Ton-Wahl merken'), t('Nächste Folge automatisch'), t('Intro überspringen'), ...(session.user?.isAdmin ? [t('In Weiterschauen ab')] : []), ...(musicFlag.pages ? [t('Überblenden'), t('Klang')] : []), ...(features.on('scrobbling') ? [t('ListenBrainz')] : [])] },
  { path: 'subtitles', title: t('Untertitel'), n: 'capO', rows: [t('Anzeigen'), t('Sprache'), t('Untertitel-Wahl merken'), t('Aussehen')] },
  { path: 'subtitles/look', title: t('Untertitel-Aussehen'), rows: [t('Größe'), t('Farbe'), t('Dunkler Hintergrund'), t('Position'), t('Zurücksetzen')] },
  { path: 'notices', title: t('Mitteilungen'), n: 'bell', rows: noticeGroups({ admin: session.user?.isAdmin === true, requests: requestsFlag.enabled, music: features.music }).flatMap((g) => g.rows.map((r) => r.title)) },
  { path: 'overview', title: t('Übersicht'), n: 'gauge', server: true, rows: [] },
  { path: 'overview/activity', title: t('Aktivität'), server: true, rows: [] },
  { path: 'libraries', title: t('Mediatheken'), n: 'library', server: true, rows: [t('Alle neu einlesen'), t('Sprache'), t('Land')] },
  { path: 'libraries/collections', title: t('Sammlungen'), server: true, rows: [t('Neue Sammlung')] },
  { path: 'libraries/subtitles', title: t('Untertitel-Suche'), server: true, rows: [t('OpenSubtitles'), t('Speichern')] },
  { path: 'people', title: t('Personen'), n: 'people', server: true, rows: [t('Person einladen')] },
  { path: 'convert', title: t('Transcoding'), n: 'film2', server: true, also: ['Umwandeln', 'Video umwandeln', 'Convert', 'Convert video', 'Optimierte Versionen', 'Optimized versions'], rows: [t('Live-Transcoding'), t('Kleinere Kopien')] },
  { path: 'convert/copies', title: t('Fertige Kopien'), server: true, rows: [] },
  { path: 'livetv', title: t('Live TV'), n: 'livetv', server: true, rows: [t('Sender hinzufügen'), t('Programmführer hinzufügen')] },
  { path: 'livetv/hints', title: t('Hinweise zu Sendern'), server: true, rows: [] },
  { path: 'requests', title: t('Anfragen'), n: 'requests', server: true, rows: [t('Anfragen über')] },
  { path: 'requests/lidarr', title: 'Lidarr', server: true, found: features.music, rows: [t('Musik anfragen'), t('Metadatenprofil')] },
  { path: 'requests/auto', title: t('Automatisch freigeben'), server: true, there: place.wish, rows: [t('Filme'), t('Serien'), t('Filme in 4K'), t('Serien in 4K')] },
  { path: 'requests/limits', title: t('Limits und Rechte'), server: true, there: place.wish || features.music, rows: [...(place.wish ? [t('Filme'), t('Serien'), t('Staffeln')] : []), ...(features.music ? [t('Alben')] : []), t('Zeitraum')] },
  { path: 'requests/rules', title: t('Regeln für Anfragen'), server: true, there: place.wish && (!features.ready || features.on('wish-overrides')), rows: [t('Regel hinzufügen')] },
  { path: 'requests/blocked', title: t('Gesperrte Titel'), server: true, there: place.wish, rows: [t('Titel sperren')] },
  { path: 'requests/tmdb', title: t('TMDB'), server: true, there: place.wish, rows: [t('Eigener Schlüssel')] },
  { path: 'connections', title: t('Verbindungen'), n: 'plug', server: true, rows: [t('Mitteilungen aufs Handy'), t('Passwörter für Musik-Apps')] },
  { path: 'connections/remote', title: t('Fernzugriff'), server: true, rows: [t('Adresse'), t('Reverse-Proxy')] },
  { path: 'connections/webhooks', title: t('Webhooks'), server: true, rows: [t('Webhook hinzufügen')] },
  { path: 'connections/inbound', title: t('Eingehende Webhooks'), server: true, there: features.on('hooks'), rows: [t('Webhook hinzufügen')] },
  { path: 'connections/plugins', title: t('Plugins'), server: true, rows: [t('Plugin hinzufügen')] },
  { path: 'connections/plugins/add', title: t('Plugin hinzufügen'), server: true, rows: [t('Quelle hinzufügen')] },
  { path: 'connections/keys', title: t('Schlüssel für Programme'), server: true, rows: [t('Schlüssel anlegen')] },
  { path: 'connections/move', title: t('Umzug'), server: true, rows: ['Jellyfin', 'Emby', 'Plex', 'Seerr'] },
  { path: 'system', title: t('System'), n: 'gear', server: true, rows: [t('Name'), t('Version'), t('Läuft seit'), t('Neue Versionen ansehen'), t('Datenbank'), t('Freier Platz'), t('Zwischenspeicher'), t('Diagnose-Datei laden'), t('Für den Jahresrückblick merken'), t('Verlauf löschen'), t('Versteckte Funktionen')] },
  { path: 'system/backups', title: t('Sicherungen'), server: true, rows: [t('Jetzt sichern'), t('Automatisch'), t('Aufgehoben'), t('Zweiter Ort'), t('Wiederherstellungscode')] },
  { path: 'system/tasks', title: t('Aufgaben'), server: true, rows: [] },
  { path: 'music', title: t('Musik holen'), n: 'music', server: true, there: features.musicFetch && musicFlag.available, rows: [], old: true }
];

/** What this person can open now. */
export const visiblePages = (): SettingsPage[] => allPages().filter((p) => p.there !== false && (!p.server || session.user?.isAdmin === true));

/** The page of a route of /settings (`/settings/people/[id]/limits`): itself, else the nearest one above that is known. */
export function pageOf(route: string, pages: SettingsPage[] = allPages()): SettingsPage | undefined {
  const parts = route.replace(/^\/settings\/?/, '').split('/');
  for (let n = parts.length; n > 0; n--) {
    const hit = pages.find((p) => p.path === parts.slice(0, n).join('/'));
    if (hit) return hit;
  }
  return undefined;
}

export type Found = { title: string; sub: string; path: string; row: boolean };

/** The search: rows and pages whose own name or page has the words; names that start with them first, 14 at most. */
export function findRows(words: string, pages: SettingsPage[] = visiblePages()): Found[] {
  const q = words.trim().toLowerCase();
  if (!q) return [];
  const also = new Set(pages.filter((p) => p.also?.some((w) => w.toLowerCase().includes(q))).map((p) => p.path));
  const all: Found[] = pages.filter((p) => p.found !== false).flatMap((p) => {
    const above = p.path.includes('/') ? pages.find((x) => x.path === p.path.split('/')[0]) : undefined;
    const sub = above ? `${above.title} · ${p.title}` : p.title;
    return [{ title: p.title, sub: above?.title ?? '', path: p.path, row: false }, ...[...new Set(p.rows)].filter((r) => r !== p.title).map((r) => ({ title: r, sub, path: p.path, row: true }))];
  });
  const starts = (f: Found) => Number(f.title.toLowerCase().startsWith(q));
  return all
    .filter((f) => f.title.toLowerCase().includes(q) || f.sub.toLowerCase().includes(q) || (!f.row && also.has(f.path)))
    .sort((a, b) => starts(b) - starts(a))
    .slice(0, 14);
}

/** Where the addresses of before lead: notices, bookmarks and the guide point at them. */
const MOVED: Record<string, string> = {
  '': 'overview',
  media: 'libraries',
  music: 'music',
  people: 'people',
  activity: 'overview/activity',
  tasks: 'system/tasks',
  backups: 'system/backups',
  playback: 'convert',
  subtitles: 'libraries/subtitles',
  collections: 'libraries/collections',
  livetv: 'livetv',
  requests: 'requests',
  notifications: 'connections/webhooks',
  import: 'connections/move',
  remote: 'connections/remote',
  extensions: 'requests',
  server: 'system'
};
export const OLD_PAGES = Object.keys(MOVED);

/** `/admin/<rest>` as it is called now. */
export function movedTo(rest: string): string {
  const [first, ...more] = rest.split('/');
  const to = MOVED[first] ?? 'overview';
  return `/settings/${first === 'people' && more[0] ? `people/${more[0]}` : to}`;
}

/** The address of a page of the settings. */
export const href = (path: string): string => `#/settings${path && `/${path}`}`;
