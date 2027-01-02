// What the page of the system says about a new version of the server.
import type { UpdateInfo } from '../api/admin';

type Tr = (key: string, args?: Record<string, string | number>) => string;

/** A new version may take ten minutes for its first start, then the one before comes back. */
export const FIRST_START_MS = 12 * 60_000;

/** How soon to ask again: an update that runs is followed closely, one that waits now and then. 0 = not at all. */
export const askAgain = (u: UpdateInfo): number => (u.progress ? 700 : u.whenFree ? 5000 : 0);

/** Who would be interrupted, one line per person. Somebody can play without the server knowing what. */
export function watchers(u: UpdateInfo, t: Tr): string[] {
  const named = (u.watching ?? []).map((w) => (w.title ? t('{user} schaut „{title}“', w) : t('{user} schaut gerade', { user: w.user })));
  return named.length ? [...new Set(named)] : u.playing ? [t('Gerade schaut jemand')] : [];
}

/** Why the newest version is not running, or ''. */
function trouble(u: UpdateInfo, t: Tr): string {
  if (u.state === 'needs_image') return t('Braucht das neue Image');
  if (u.state !== 'failed') return '';
  switch (u.reason) {
    case 'start_failed': return t('Hier nicht gestartet. Version {version} läuft wieder.', { version: u.current ?? '' });
    case 'start_postponed': return t('Konnte noch nicht starten');
    case 'bad_signature': return t('Die Unterschrift stimmt nicht');
    case 'bad_hash': return t('Die Datei war beschädigt');
    case 'no_file': return t('Für diesen Rechner gibt es keine Datei');
    case 'no_space': return t('Zu wenig Platz im Ordner /config');
    case 'backup_failed': return t('Die Sicherung hat nicht geklappt');
    case 'can_not_run': return t('Läuft auf diesem Rechner nicht');
    default: return t('Das Laden hat nicht geklappt');
  }
}

/** The small line under the new version. */
export function updateLine(u: UpdateInfo, t: Tr): { text: string; bad: boolean } {
  const p = u.progress;
  if (p) {
    const part = p.total > 0 ? Math.min(100, Math.floor((p.done / p.total) * 100)) : 0;
    const text = p.phase === 'downloading' ? t('Lädt … {n} %', { n: part }) : p.phase === 'checking' ? t('Prüft …') : p.phase === 'saving' ? t('Sichert …') : t('Der Server startet neu');
    return { text, bad: false };
  }
  if (u.whenFree) return { text: [t('Startet, sobald niemand mehr schaut'), ...watchers(u, t)].join(' · '), bad: false };
  const why = trouble(u, t);
  return { text: why, bad: !!why };
}
