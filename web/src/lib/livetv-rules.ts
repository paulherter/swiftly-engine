// Display mapping for the Live TV admin page. The server decides everything (health, notes, order);
// this file only groups and words what it sends.
import type { LiveGuide, LiveHealth, LiveTuner } from './api/admin';
import { ApiError } from './api/core';
import { t } from './i18n';

/** Guide sources as the server's fallback chains: a primary and its fallbacks in the server's `position` order. */
export function guideChains(guides: LiveGuide[]): { primary: LiveGuide; fallbacks: LiveGuide[] }[] {
  const primaries = guides.filter((g) => g.fallbackOf === null);
  return primaries.map((primary) => ({
    primary,
    fallbacks: guides.filter((g) => g.fallbackOf === primary.id).sort((a, b) => a.position - b.position)
  }));
}

/** Where a source points, without anything secret: the host of an address, the file name of a path, or "built in". */
export function sourceLabel(source: string): string {
  if (source.startsWith('preset:')) return t('Eingebaute Liste');
  try {
    const u = new URL(source);
    if (u.protocol === 'http:' || u.protocol === 'https:') return u.host;
  } catch {
    /* a file path */
  }
  return source.split(/[\\/]/).filter(Boolean).pop() ?? source;
}

/** "vor 5 Min." and so on. */
export function ago(ms: number, now: number): string {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 60) return t('gerade eben');
  const m = Math.round(s / 60);
  if (m < 60) return t('vor {n} Min.', { n: m });
  const h = Math.round(m / 60);
  if (h < 48) return t('vor {n} Std.', { n: h });
  return t('vor {n} Tagen', { n: Math.round(h / 24) });
}

export type SourceState = { kind: 'pending' } | { kind: 'ok'; text: string } | { kind: 'error'; text: string };

/** The state of one tuner or guide row: not read yet, read at a time, or the server's error line. */
export function sourceState(lastOk: number | null, lastError: string | null, now: number): SourceState {
  if (lastError) return { kind: 'error', text: lastError };
  if (lastOk === null) return { kind: 'pending' };
  return { kind: 'ok', text: t('Zuletzt gelesen {when}', { when: ago(lastOk, now) }) };
}

/** One line over the counts the server sends; empty when nothing was checked yet. */
export function healthLine(h: LiveHealth): string {
  const parts: string[] = [];
  if (h.ok) parts.push(t('{n} antworten', { n: h.ok }));
  if (h.dead) parts.push(t('{n} antworten nicht', { n: h.dead }));
  if (h.geo) parts.push(t('{n} nur in Deutschland', { n: h.geo }));
  if (h.unknown) parts.push(t('{n} noch nicht geprüft', { n: h.unknown }));
  return parts.join(' · ');
}

/** True while a freshly added source has neither a time nor an error (the server reads it in the background). A fallback
    is read only when its primary fails, so one that was never needed is waiting, not being read. */
export const stillReading = (rows: { lastOk: number | null; lastError: string | null; fallbackOf?: string | null }[]): boolean => rows.some((r) => r.lastOk === null && !r.lastError && !r.fallbackOf);

/** Why the server does not take an address or a file that was typed (`check_source` in engine-api-swiftly); its own words are English notes. */
function sourceError(m: string): string {
  if (/file does not exist/.test(m)) return t('Datei nicht gefunden');
  if (/file must lie/.test(m)) return t('Datei liegt außerhalb der Ordner');
  if (/http:\/\/|not a valid address/.test(m)) return t('Die Adresse beginnt mit http:// oder https://.');
  if (/address of the tuner/.test(m)) return t('Trag die Adresse des Tuners ein, zum Beispiel 192.168.1.50.');
  if (/there already/.test(m)) return t('Diesen Tuner gibt es schon.');
  if (/whole address/.test(m)) return t('Gib die ganze Adresse ein.');
  // A changed source is read before it is saved.
  const why = READ_ERRORS.find(([r]) => r.test(m.replace(/^source: /, '')))?.[1]();
  return why ? t('{why}. Es bleibt alles, wie es war.', { why }) : t('Diese Adresse geht nicht.');
}
/** One clear German line for a failed Live TV call. */
export function liveError(e: unknown): string {
  if (e instanceof ApiError && e.kind === 'offline') return t('Keine Verbindung. Versuch es gleich noch mal.');
  if (e instanceof ApiError && e.kind === 'server') {
    if (/source|address|url|folder|path|not allowed/i.test(e.message)) return sourceError(e.message);
    if (/name/i.test(e.message)) return t('Gib einen Namen mit 1 bis 120 Zeichen ein.');
  }
  return t('Das hat nicht geklappt. Versuch es noch mal.');
}

const READ_ERRORS: [RegExp, () => string][] = [
  [/^the server answered (401|403)$/, () => t('Zugang abgelehnt')],
  [/^the server answered (404|410)$/, () => t('Adresse nicht gefunden')],
  [/not reachable|no answer|download failed|timeout| answered \d/, () => t('Antwortet nicht')],
  [/^the file does not exist/, () => t('Datei nicht gefunden')],
  [/^the file must lie/, () => t('Datei liegt außerhalb der Ordner')],
  [/channel scan/, () => t('Starte zuerst den Suchlauf am Tuner')],
  [/no channels|^no channel /, () => t('Enthält keine Sender')],
  [/no programmes|older than|nothing current|the guide has only/, () => t('Enthält kein aktuelles Programm')],
  [/too large/, () => t('Zu groß')],
  [/not an|not valid|DOCTYPE|damaged|cannot be read|cannot read/, () => t('Nicht lesbar')]
];
/** Why a source was not read, in short words. The server's lines are in `engine-livetv`. */
export const readError = (error: string): string => READ_ERRORS.find(([r]) => r.test(error))?.[1]() ?? t('Hat nicht geklappt');

/** A guide that was read well can still have no programme for now: the server says no error then. */
export const guideProblem = (g: Pick<LiveGuide, 'lastOk' | 'programs'>): string => (g.lastOk !== null && g.programs === 0 ? t('Enthält kein aktuelles Programm') : '');

/** The notes of all channels, one row per note: the same words for ten channels are said once. */
export function channelNotes(tuners: Pick<LiveTuner, 'health'>[]): { key: string; note: string; names: string[] }[] {
  const rows: { key: string; note: string; names: string[] }[] = [];
  for (const n of tuners.flatMap((x) => x.health.notes)) {
    const key = `${n.health}|${n.note}`;
    const row = rows.find((r) => r.key === key);
    if (!row) rows.push({ key, note: n.note, names: [n.name] });
    else if (!row.names.includes(n.name)) row.names.push(n.name);
  }
  return rows;
}

/** An address, a file in the folder of the server, or an HDHomeRun tuner. */
export const sourceProblem = (s: string, guide = false): string | undefined =>
  /^https?:\/\/\S+$/i.test(s) || s.startsWith('/') || (!guide && /^hdhomerun:\S+$/.test(s)) ? undefined : t('Die Adresse beginnt mit http:// oder https://.');
