// The background jobs of the server: their groups, and what the small line of one says.
import type { AdminTask } from '../api/admin';
import { percent } from '../format';
import { lang, t } from '../i18n';
import { taskTextEn } from '../i18n/tasks';
import { agoText } from './person-line';
import { dayTime, span } from './when';

const GROUPS: [string, () => string][] = [['library', () => t('Mediatheken')], ['media', () => t('Medien')], ['maintenance', () => t('Wartung')]];
const groupOf = (x: AdminTask) => (GROUPS.some(([k]) => k === x.categoryKey) ? x.categoryKey : 'maintenance');
/** The jobs under their headings. The one for optimized versions is there with its feature. */
export const taskGroups = (l: AdminTask[], optimized: boolean): [string, AdminTask[]][] =>
  GROUPS.map(([k, title]): [string, AdminTask[]] => [title(), l.filter((x) => groupOf(x) === k && (optimized || x.key !== 'optimize'))]).filter(([, items]) => items.length > 0);

/** The server names its jobs in German; English is looked up by key. */
export const taskName = (x: Pick<AdminTask, 'key' | 'name'>): string => (lang === 'en' ? (taskTextEn[x.key]?.name ?? x.name) : x.name);
export const share = (p: AdminTask['progress']): number | null => (p && p.total > 0 ? Math.min(1, p.done / p.total) : null);
export const failed = (x: AdminTask): boolean => x.state !== 'running' && x.last?.ok === false;

/** Shortly ago in hours, else the day and the time. */
const when = (ms: number) => (Date.now() - ms < 3 * 3_600_000 ? agoText(ms) : dayTime(ms));
export function taskLine(x: AdminTask): string {
  if (x.state === 'running') {
    const p = share(x.progress);
    return p === null ? t('Läuft gerade') : `${t('Läuft gerade')} · ${percent(Math.round(p * 100))}`;
  }
  if (!x.last) return t('Noch nie gelaufen');
  return x.last.ok ? `${when(x.last.startedAt)} · ${span(x.last.durationMs)}` : `${x.last.errorText ? t(x.last.errorText) : t('Fehlgeschlagen')} · ${when(x.last.startedAt)}`;
}
