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
};

/** Every page, in the order of the list. */
export const allPages = (): SettingsPage[] => [
  { path: 'account', title: t('Konto'), also: ['Profil wechseln', 'Switch profile'], rows: [t('Profilbild'), t('Passwort ändern'), t('PIN'), t('Sprache'), t('Abmelden')] },
  { path: 'account/devices', title: t('Geräte'), also: ['Angemeldete Geräte', 'Signed-in devices'], rows: [t('Gerät verbinden')] },
  { path: 'account/links', title: t('Verknüpfungen'), there: features.on('scrobbling'), also: ['Scrobbeln', 'Scrobbling', 'Verbundene Konten', 'Connected accounts'], rows: [t('ListenBrainz')] },
  { path: 'home', title: t('Startseite'), n: 'home', also: ['Aussehen', 'Appearance'], rows: session.user?.isAdmin ? [t('In Weiterschauen ab')] : [] },
  { path: 'playback', title: t('Wiedergabe'), n: 'playO', also: ['Ton-Wahl merken', 'Untertitel-Wahl merken', 'Sprache', 'Language'], rows: [t('Ton'), t('Untertitel'), t('Anzeigen'), t('Aussehen'), t('Merken|Auswahl'), t('Nächste Folge automatisch'), t('Intro überspringen'), ...(musicFlag.pages ? [t('Überblenden'), t('Klang')] : [])] },
  { path: 'playback/subtitles', title: t('Untertitel-Aussehen'), rows: [t('Größe'), t('Farbe'), t('Dunkler Hintergrund'), t('Position')] },
  { path: 'notices', title: t('Mitteilungen'), n: 'bell', also: ['Freigegeben', 'Abgelehnt', 'Fehlgeschlagen', 'Problem gelöst', 'Glocke', 'Approved', 'Declined', 'Failed', 'Push'], rows: noticeGroups({ admin: session.user?.isAdmin === true, requests: requestsFlag.enabled, music: features.music }).flatMap((g) => g.rows.map((r) => r.title)) },
  { path: 'overview', title: t('Übersicht'), n: 'gauge', server: true, rows: [] },
  { path: 'overview/activity', title: t('Aktivität'), server: true, rows: [] },
  { path: 'libraries', title: t('Mediatheken'), n: 'library', server: true, rows: [t('Alle neu einlesen'), t('Sprache'), t('Land')] },
  { path: 'libraries/collections', title: t('Sammlungen'), server: true, rows: [t('Neue Sammlung')] },
  { path: 'people', title: t('Personen'), n: 'people', server: true, also: ['Grenzen', 'Limits', 'Gemeinsam schauen', 'Watch together', 'Jugendschutz', 'Parental controls', 'Von unterwegs', 'Away from home'], rows: [t('Person einladen')] },
  { path: 'convert', title: t('Transcoding'), n: 'film2', server: true, also: ['Umwandeln', 'Video umwandeln', 'Convert', 'Convert video', 'Optimierte Versionen', 'Optimized versions'], rows: [t('Live-Transcoding'), t('Grafikkarte'), t('Kleinere Kopien')] },
  { path: 'convert/card', title: t('Grafikkarte'), server: true, also: ['Hardware', 'GPU', 'Hardwarebeschleunigung', 'Hardware acceleration', 'VAAPI', 'QSV', 'NVENC'], rows: [t('Nochmal prüfen')] },
  { path: 'convert/details', title: t('Genauer einstellen'), server: true, rows: [t('Umwandeln mit'), t('Ohne Grafikkarte umwandeln'), t('In HEVC umwandeln'), t('Filme gleichzeitig'), t('Filme pro Person'), t('Platz freihalten')] },
  { path: 'convert/copies', title: t('Fertige Kopien'), server: true, rows: [] },
  { path: 'livetv', title: t('Live TV'), n: 'livetv', server: true, rows: [t('Sender hinzufügen'), t('Programmführer hinzufügen')] },
  { path: 'livetv/hints', title: t('Hinweise zu Sendern'), server: true, rows: [] },
  { path: 'requests', title: t('Anfragen'), n: 'requests', server: true, also: ['Einzelne Staffeln anfragen', 'Specials anfragen'], rows: [t('Anfragen über'), ...(place.wish ? [t('Bei Serien erlaubt')] : [])] },
  { path: 'requests/lidarr', title: 'Lidarr', server: true, found: features.music, rows: [t('Musik anfragen'), t('Metadatenprofil')] },
  { path: 'requests/music', title: t('Soulseek und Usenet'), server: true, there: features.musicFetch && musicFlag.available, also: ['Musik holen', 'Get music', 'slskd'], rows: ['Prowlarr', 'SABnzbd', t('Alben holen'), t('Formate'), t('Gesucht'), t('Quarantäne')] },
  { path: 'requests/music/details', title: t('Genauer einstellen'), server: true, there: features.musicFetch && musicFlag.available, rows: [] },
  { path: 'requests/limits', title: place.wish ? t('Freigabe und Limits') : t('Limits'), server: true, there: place.wish || features.music, also: ['Limits und Rechte', 'Limits and rights'], rows: [...(place.wish ? [t('Automatisch freigeben'), t('Filme'), t('Serien'), t('Staffeln')] : []), ...(features.music ? [t('Alben')] : []), t('Zeitraum')] },
  { path: 'requests/rules', title: t('Sonderregeln'), server: true, also: ['Regeln für Anfragen', 'Request rules'], there: place.wish && (!features.ready || features.on('wish-overrides')), rows: [t('Regel hinzufügen')] },
  { path: 'requests/details', title: t('Genauer einstellen'), server: true, there: place.wish, rows: [t('Hängende Anfragen aufgeben')] },
  { path: 'requests/blocked', title: t('Gesperrte Titel'), server: true, there: place.wish, rows: [t('Titel sperren')] },
  { path: 'connections', title: t('Verbindungen'), n: 'plug', server: true, rows: [t('Mitteilungen aufs Handy'), t('Anmelden mit Musik-Apps')] },
  { path: 'connections/remote', title: t('Fernzugriff'), server: true, rows: [t('Adresse'), t('Eigene Domain'), t('Adresse von außen')] },
  { path: 'connections/subtitles', title: t('OpenSubtitles'), server: true, also: ['Untertitel-Suche', 'Subtitle search'], rows: [t('Speichern')] },
  { path: 'connections/tmdb', title: t('TMDB'), server: true, rows: [t('Eigener Schlüssel')] },
  { path: 'connections/acoustid', title: t('Titel erkennen'), server: true, there: features.musicFetch, rows: [t('AcoustID-Schlüssel')] },
  { path: 'connections/webhooks', title: t('Webhooks'), server: true, also: ['Eingehende Webhooks', 'Incoming webhooks'], rows: [t('Webhook hinzufügen'), t('Adresse anlegen')] },
  { path: 'connections/plugins', title: t('Plugins'), server: true, rows: [t('Plugin hinzufügen')] },
  { path: 'connections/plugins/add', title: t('Plugin hinzufügen'), server: true, rows: [t('Quelle hinzufügen')] },
  { path: 'connections/keys', title: t('API-Schlüssel'), server: true, also: ['Schlüssel für Programme', 'Keys for programs'], rows: [t('Schlüssel anlegen')] },
  { path: 'system', title: t('System'), n: 'gear', server: true, also: ['Neue Versionen ansehen', 'See new versions', 'Läuft seit', 'Update'], rows: [t('Name'), t('Version'), t('Speicher'), t('Diagnose-Datei laden'), t('Für den Jahresrückblick merken'), t('Verlauf löschen')] },
  { path: 'system/storage', title: t('Speicher'), server: true, rows: [t('Freier Platz'), t('Datenbank'), t('Zwischenspeicher')] },
  { path: 'system/backups', title: t('Sicherungen'), server: true, rows: [t('Jetzt sichern'), t('Automatisch'), t('Zweiter Ort'), t('Wiederherstellungscode')] },
  { path: 'system/tasks', title: t('Aufgaben'), server: true, rows: [] },
  { path: 'system/tasks/upkeep', title: t('Wartung'), server: true, rows: [] },
  { path: 'system/move', title: t('Umzug'), server: true, rows: ['Jellyfin', 'Emby', 'Plex', 'Seerr'] }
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
  music: 'requests/music',
  people: 'people',
  activity: 'overview/activity',
  tasks: 'system/tasks',
  backups: 'system/backups',
  playback: 'convert',
  subtitles: 'connections/subtitles',
  collections: 'libraries/collections',
  livetv: 'livetv',
  requests: 'requests',
  notifications: 'connections/webhooks',
  import: 'system/move',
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

/** Pages that went to another place inside the settings: what the address starts with, and where that is now. The longer one first. */
const WENT: [RegExp, string][] = [
  [/^(people\/[^/]+)\/limits$/, '$1'],
  [/^music$/, 'requests/music'],
  [/^requests\/auto$/, 'requests/limits'],
  [/^connections\/inbound$/, 'connections/webhooks'],
  [/^subtitles\/look$/, 'playback/subtitles'],
  [/^subtitles$/, 'playback'],
  [/^libraries\/subtitles$/, 'connections/subtitles'],
  [/^requests\/tmdb$/, 'connections/tmdb'],
  [/^connections\/move(?=\/|$)/, 'system/move']
];
/** Where a page of before is now; undefined = it never went. */
export function nowAt(path: string): string | undefined {
  const hit = WENT.find(([was]) => was.test(path));
  return hit && path.replace(...hit);
}

/** The address of a page of the settings. */
export const href = (path: string): string => `#/settings${path && `/${path}`}`;
