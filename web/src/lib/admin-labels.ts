// Words for what the engine sends as data fields on the admin pages (the engine sends codes and numbers, never sentences).
import type { Light, PlayingNow } from './api/admin';
import type { SignName } from './parts/Sign.svelte';

type Tr = (key: string, vars?: Record<string, string | number>) => string;

/** The small grey line under a title on the Wiedergaben card: an episode says "S1 · F4", a track says "Artist · Album", else the year. */
export function playingLine(p: Pick<PlayingNow, 'season' | 'episode' | 'artist' | 'album' | 'year'>, t: Tr): string {
  if (p.season != null && p.episode != null) return t('S{s} · F{e}', { s: p.season, e: p.episode });
  const music = [p.artist, p.album].filter(Boolean).join(' · ');
  if (music) return music;
  return p.year ? String(p.year) : '';
}

/** The sentence of one traffic light of the Server page. A light without a known code shows the engine's own line. */
export function lightLine(l: Light, t: Tr): string {
  const a = l.args ?? {};
  switch (l.code) {
    case 'backup_ok': return t('{count} geprüft, die neueste ist {hours} Std. alt', a);
    case 'backup_none': return t('Noch keine Sicherung');
    case 'backup_failed': return t('Letzte Sicherung fehlgeschlagen: {error}', a);
    case 'second_ok': return t('{count} Kopien in {path}', a);
    case 'second_missing': return t('Alle Sicherungen liegen auf derselben Platte wie der Server. Binde einen Ordner auf einer anderen Platte unter /backups ein.');
    case 'second_same_disk': return t('{path} liegt auf derselben Platte wie /config', a);
    case 'second_full': return t('{path} ist voll', a);
    case 'second_not_writable': return t('Der Server darf in {path} nicht schreiben', a);
    case 'second_failed': return t('Das Kopieren nach {path} hat nicht geklappt', a);
    case 'second_no_answer': return t('{path} antwortet nicht', a);
    case 'disk_free': return t('{mb} MB frei auf /config', a);
    case 'disk_unknown': return t('Freier Platz unbekannt');
    case 'database_ok': return t('{size} MB, WAL {wal} MB, {free} MB frei', a);
    case 'database_damaged': return t('Beschädigt: {size} MB, WAL {wal} MB, {free} MB frei', a);
    case 'cache_use': return t('{used} MB belegt, {freed} MB seit dem Start geleert', a);
    case 'media_vanished': return t('Viele Titel sind verschwunden. Ist das Laufwerk verbunden?');
    case 'media_offline': return t('Der Medienordner ist nicht erreichbar. Prüfe, ob die Platte oder das Netzlaufwerk läuft.');
    case 'proxy_unlisted': return t('Der Server vertraut ihm nicht. Wer über ihn kommt, zählt deshalb als außen. Trag {address} unter trusted_proxies in der engine.toml ein und starte den Server neu.', a);
    case 'proxy_quiet': return t('Wer über ihn kommt, zählt deshalb als außen. Stell ihn so ein, dass er X-Forwarded-For mitschickt.');
    case 'proxy_range': return t('In trusted_proxies steht ein Bereich, in dem auch Geräte zu Hause liegen. Über den Proxy bleiben Kontenliste, PIN und Konten ohne Passwort deshalb zu. Trag statt des Bereichs {address} in der engine.toml ein und starte den Server neu.', a);
    case 'home_unsure': return t('In den letzten 7 Tagen sah der Server bei jemandem nicht, von wo die Anmeldung kommt. Kontenliste, PIN und Konten ohne Passwort blieben dann zu. Gib den Konten ein Passwort, oder ändere den Aufbau so, dass die echte Adresse ankommt. Danach verschwindet der Hinweis spätestens nach einer Woche.');
    default: return l.line;
  }
}

/** What the server did with its own database at the last start, one sentence each; every other problem of the list has its place elsewhere. */
export function databaseNotes(problems: { id: string }[] | undefined, t: Tr): string[] {
  const says: Record<string, string> = {
    database_restored: t('Die Datenbank war beschädigt. Der Server hat eine Sicherung eingesetzt. Was danach geschah, kann fehlen.'),
    database_reset: t('Die Datenbank war beschädigt und es gab keine brauchbare Sicherung. Der Server hat leer angefangen.'),
    backup_dates_doubtful: t('Eine Sicherung trägt ein Datum in der Zukunft. Prüfe die Uhr des Servers.'),
    restore_failed: t('Das Wiederherstellen hat nicht geklappt. Die bisherige Datenbank läuft weiter.')
  };
  return Object.keys(says).filter((id) => problems?.some((p) => p.id === id)).map((id) => says[id]);
}

/** The sign of a line of the activity: what is wrong first, then what it is about (the kinds of the engine, Jellyfin's names). */
export function activitySign(e: { type: string; severity: string }): SignName {
  if (e.severity !== 'info') return 'warnO';
  const is = (...words: string[]) => words.some((w) => e.type.toLowerCase().includes(w));
  if (is('playback')) return 'playO';
  if (is('session', 'auth', 'login', 'password')) return 'key';
  if (is('user')) return 'person';
  if (is('backup')) return 'copy';
  if (is('scan', 'task', 'update')) return 'reload';
  if (is('request')) return 'requests';
  return 'info';
}

/** The title of the row about a proxy whose visitors cannot be told apart. */
export const proxyTitle = (l: Light, t: Tr): string =>
  l.code === 'proxy_range' ? t('Proxy {address} steht in einem zu großen Bereich', l.args ?? {}) : l.code === 'proxy_unlisted' ? t('Proxy {address} ist nicht eingetragen', l.args ?? {}) : t('Proxy {address} sagt nicht, wer kommt', l.args ?? {});
