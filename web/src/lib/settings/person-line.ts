// The small line under a person's name: what is special about them, else when they were last here.
import type { Person } from '../api/admin';
import { lang, t } from '../i18n';
import { noticeAge } from '../notices';
import { isInvited, isLocked } from './person-rules';

const lastSeen = (p: Person) => Math.max(p.lastLoginAt ?? 0, ...p.devices.map((d) => d.lastSeenAt));
export const agoText = (ms: number): string => {
  const s = noticeAge(ms, Date.now(), t, lang);
  return s.charAt(0).toUpperCase() + s.slice(1);
};
export function personLine(p: Person): string {
  if (isLocked(p)) return t('Gesperrt');
  // An administrator who moved over waits for a link like everybody else: the list has to show it, the bell counts them.
  if (p.isAdmin) return isInvited(p) ? `${t('Administrator')} · ${t('Eingeladen')}` : t('Administrator');
  if (isInvited(p)) return t('Eingeladen');
  const seen = lastSeen(p);
  return seen ? t('Zuletzt da: {when}', { when: noticeAge(seen, Date.now(), t, lang) }) : t('Noch nie angemeldet');
}
