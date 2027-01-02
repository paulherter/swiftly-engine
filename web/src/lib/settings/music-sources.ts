// Soulseek (slskd) and Usenet (Prowlarr and SABnzbd): what their pages say, and the rules for what both have in common.
import { admin, type QuarantineRow, type SlskdInput, type SlskdProbe, type SlskdView, type UsenetInput, type UsenetProblem, type UsenetView, type WantedRow } from '../api/admin';
import { lang, t } from '../i18n';

export type Wanted = WantedRow & { usenet?: boolean };
export type Held = QuarantineRow & { usenet?: boolean };

/** Every album one of the two works on: the ones still looked for first, the next try on top. */
export async function allWanted(): Promise<Wanted[]> {
  const [slskd, more] = await Promise.all([admin.wanted(), admin.usenetWanted()]);
  return [...slskd, ...more.map((w) => ({ ...w, usenet: true }))].sort((a, b) => Number(a.stage !== 'wanted') - Number(b.stage !== 'wanted') || (a.nextAttemptAt ?? 0) - (b.nextAttemptAt ?? 0));
}
/** Downloads that did not pass the check, the newest first. */
export async function allHeld(): Promise<Held[]> {
  const [slskd, more] = await Promise.all([admin.quarantine(), admin.usenetQuarantine()]);
  return [...slskd, ...more.map((q) => ({ ...q, usenet: true }))].sort((a, b) => b.at - a.at);
}

// ---- what is saved ----

/** The saved connection as the server takes it back: the whole of it with the change on top. Without a key the saved one stays. */
export const slskdBody = (v: SlskdView, patch: Partial<SlskdInput> = {}): SlskdInput => ({ url: v.url, downloadsDir: v.downloadsDir, mode: v.mode, formats: v.formats, minSpeedKib: v.minSpeedKib, enabled: v.enabled, ...patch });
export const usenetBody = (v: UsenetView, patch: Partial<UsenetInput> = {}): UsenetInput => ({ prowlarrUrl: v.prowlarrUrl, sabUrl: v.sabUrl, completeDir: v.completeDir, category: v.category, formats: v.formats, afterTries: v.afterTries, enabled: v.enabled, ...patch });

/** Best first: the order is the one the server looks in. */
export const FORMATS = ['flac', 'mp3'];
export const formatRows = (): [string, string][] => [['flac', 'FLAC'], ['mp3', t('MP3 (320 oder V0)')]];
export const inOrder = (l: string[]): string[] => FORMATS.filter((f) => l.includes(f));
/** Both services take the same: then one row stands for both. */
export const sameFormats = (a: string[], b: string[]): boolean => inOrder(a).join() === inOrder(b).join();

// ---- the values behind "Genauer einstellen" ----

/** Formats in the row itself, without what the sheet says about them. */
export const formatWord = (l: string[]): string => inOrder(l).map((f) => f.toUpperCase()).join(', ');

/** Everybody is asked, however slow; Soulseek looks three times before Usenet does. null = the server's choice. */
export const SLOWEST = 0;
export const TRIES = 3;
export const ownSpeed = (v: SlskdView | null): number | null => (v && v.minSpeedKib !== SLOWEST ? v.minSpeedKib : null);
export const ownTries = (v: UsenetView | null): number | null => (v && v.afterTries !== TRIES ? v.afterTries : null);
export const speedWord = (n: number): string => (n ? t('unter {n} KiB/s', { n }) : t('Nein'));
export const triesWord = (n: number): string => (n === 1 ? t('1 Mal') : t('{n} Mal', { n }));

// ---- what stands beside them ----

/** What is wrong with a slskd that answered; '' = nothing. */
export const slskdTrouble = (p: SlskdProbe): string =>
  p.downloadsDirOk === false ? t('Den Ordner kann der Server nicht lesen.') : p.status.loggedIn ? '' : p.status.connected ? t('Mit Soulseek verbunden, aber nicht angemeldet') : t('slskd läuft, ist aber nicht mit Soulseek verbunden');
export const problem = (name: string, p?: UsenetProblem | null) =>
  p === 'bad_key' ? t('{name} lehnt den Schlüssel ab.', { name }) : p === 'unreachable' ? t('{name} antwortet nicht.', { name }) : p ? t('{name} meldet einen Fehler.', { name }) : '';

/** A reason that names the service: `sabnzbd_unreachable`. */
function service(r: string): string {
  const m = /^(slskd|prowlarr|sabnzbd)_(unreachable|busy|refused|error)$/.exec(r);
  if (!m) return '';
  const name = { slskd: 'slskd', prowlarr: 'Prowlarr', sabnzbd: 'SABnzbd' }[m[1]!];
  return ({ unreachable: t('{name} antwortet nicht', { name: name! }), busy: t('{name} ist ausgelastet', { name: name! }), refused: t('{name} lehnt ab', { name: name! }), error: t('{name} meldet einen Fehler', { name: name! }) })[m[2]!]!;
}
const USENET = (r: string) =>
  ({
    no_results: t('Im Usenet gibt es das Album nicht'),
    no_match: t('Im Usenet passt nichts zu Album und Format'),
    grab_failed: t('SABnzbd nimmt den Download nicht an')
  })[r];
const why = (r: string, note: string, viaUsenet?: boolean) =>
  service(r) || (viaUsenet && USENET(r)) || (({
    no_results: t('Soulseek hat nichts gefunden'),
    no_match: t('Nur langsame oder pausierte Nutzer hatten es'),
    no_tracklist: t('MusicBrainz kennt die Titelliste nicht'),
    musicbrainz_down: t('MusicBrainz antwortet nicht'),
    grab_failed: t('Die Nutzer sind offline oder lehnen ab'),
    import_failed: t('Übernehmen hat nicht geklappt'),
    download_failed: t('Der Download hat nicht geklappt'),
    quarantined: t('Der Download liegt in der Quarantäne'),
    stalled: t('Der Download kam nicht voran'),
    still_loading: t('Der alte Download läuft noch, erst danach geht es weiter'),
    lost: t('Der Download ist in SABnzbd verschwunden'),
    order_lost: t('Der Download kam nicht an'),
    order_unclear: t('SABnzbd zeigt den Download doppelt, sieh dort nach'),
    import_waits: t('Übernehmen klappt noch nicht, gleich noch mal'),
    queued: t('In der Warteschlange'),
    ordering: t('Wird geladen'),
    downloading: t('Wird geladen'),
    imported: t('In der Mediathek')
  })[r] ?? (note || r));
const stage = (s: WantedRow['stage']) => ({ wanted: t('Gesucht'), downloading: t('Lädt'), imported: t('Fertig') })[s];
function next(ms: number): string {
  const d = ms - Date.now();
  if (d <= 60_000) return t('Gleich');
  const m = Math.round(d / 60_000);
  if (m < 90) return t('In {n} Min.', { n: m });
  const h = Math.round(m / 60);
  return h < 36 ? t('In {n} Std.', { n: h }) : t('In {n} Tagen', { n: Math.round(h / 24) });
}

/** The small line of an album that is looked for. */
export const wantedLine = (w: Wanted) =>
  [w.stage === 'downloading' ? stage(w.stage) : why(w.reason, w.note, w.usenet), w.stage === 'wanted' && w.attempts > 0 ? t('{n}. Versuch', { n: w.attempts }) : '', w.stage === 'wanted' && w.nextAttemptAt ? next(w.nextAttemptAt) : ''].filter(Boolean).join(' · ');


const heldWhy = (r: string, note: string) =>
  ({
    unreadable: t('Eine Datei lässt sich nicht lesen'),
    wrong_count: t('Falsche Anzahl Titel'),
    too_short: t('Zu kurz'),
    fake_format: t('Kein echtes FLAC (steckt in einem anderen Format)'),
    wrong_length: t('Die Länge passt nicht zum Album'),
    wrong_album: t('Die Tags gehören zu einem anderen Album'),
    wrong_track: t('Die Tags gehören zu einem anderen Titel'),
    replaced_by_flac: t('Ersetzt durch FLAC (alte Dateien, bis die neuen in der Mediathek sind)')
  })[r] ?? (note || r);
/** The small line of a download that waits for a decision. */
export const heldLine = (q: Held): string => [heldWhy(q.reason, q.note), q.files === 1 ? t('1 Datei') : t('{n} Dateien', { n: q.files }), new Date(q.at).toLocaleDateString(lang, { day: 'numeric', month: 'short' }), q.user ?? ''].filter(Boolean).join(' · ');
