// The background jobs of the server: their groups, and what the small line of one says.
import type { AdminTask } from '../api/admin';
import { percent } from '../format';
import { lang, t } from '../i18n';
import { taskTextEn } from '../i18n/tasks';
import { agoText } from './person-line';
import { dayTime, span } from './when';

const GROUPS: [string, () => string][] = [['library', () => t('Mediatheken')], ['media', () => t('Medien')], ['maintenance', () => t('Wartung')]];
const groupOf = (x: AdminTask) => (GROUPS.some(([k]) => k === x.categoryKey) ? x.categoryKey : 'maintenance');
/** Keeps the server itself in order: nobody starts these for their films. */
export const isUpkeep = (x: AdminTask): boolean => groupOf(x) === 'maintenance';
/** The jobs under their headings. */
export const taskGroups = (l: AdminTask[]): [string, AdminTask[]][] =>
  GROUPS.map(([k, title]): [string, AdminTask[]] => [title(), l.filter((x) => groupOf(x) === k)]).filter(([, items]) => items.length > 0);

/** The server names its jobs in German; English is looked up by key. */
export const taskName = (x: Pick<AdminTask, 'key' | 'name'>): string => (lang === 'en' ? (taskTextEn[x.key]?.name ?? x.name) : x.name);
export const share = (p: AdminTask['progress']): number | null => (p && p.total > 0 ? Math.min(1, p.done / p.total) : null);
export const failed = (x: AdminTask): boolean => x.state !== 'running' && x.last?.ok === false;

/** Titles a job could not do, and the reason most of them share: "12 fehlen · Zu wenig freier Speicher." */
function missing(x: AdminTask): string {
  const { failed: n = 0, failures = [] } = x.stats ?? {};
  if (!n) return '';
  const count = new Map<string, number>();
  for (const f of failures) count.set(f.reasonText, (count.get(f.reasonText) ?? 0) + 1);
  const why = [...count].sort((a, b) => b[1] - a[1])[0]?.[0];
  return [t('{n} fehlen', { n }), why ? t(why) : ''].filter(Boolean).join(' · ');
}

/** Shortly ago in hours, else the day and the time. */
const when = (ms: number) => (Date.now() - ms < 3 * 3_600_000 ? agoText(ms) : dayTime(ms));
export function taskLine(x: AdminTask): string {
  if (x.state === 'running') {
    const p = share(x.progress);
    return p === null ? t('Läuft gerade') : `${t('Läuft gerade')} · ${percent(Math.round(p * 100))}`;
  }
  if (!x.last) return t('Noch nie gelaufen');
  const without = missing(x);
  if (x.last.ok && without) return without;
  return x.last.ok ? `${when(x.last.startedAt)} · ${span(x.last.durationMs)}` : `${x.last.errorText ? t(x.last.errorText) : t('Fehlgeschlagen')} · ${when(x.last.startedAt)}`;
}
