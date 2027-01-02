// Points in time and spans as the rows of the settings say them.
import { lang, t } from '../i18n';

const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;
const clock = new Intl.DateTimeFormat(lang, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
/** The engine sends seconds in some places. */
const inMs = (n: number) => (n < 1e12 ? n * 1000 : n);

/** "Heute, 04:00", "Gestern, 04:00", "Montag, 04:00", older with the date. */
export function dayTime(at: number, now = Date.now()): string {
  const ms = inMs(at);
  const start = (x: number) => new Date(x).setHours(0, 0, 0, 0);
  // Rounded: a day of a clock change has 23 or 25 hours.
  const days = Math.round((start(now) - start(ms)) / DAY);
  const time = clock.format(ms);
  if (days === 0) return t('Heute, {time}', { time });
  if (days === 1) return t('Gestern, {time}', { time });
  if (days > 1 && days < 7) return `${new Intl.DateTimeFormat(lang, { weekday: 'long' }).format(ms)}, ${time}`;
  const other = new Date(ms).getFullYear() !== new Date(now).getFullYear();
  return `${new Intl.DateTimeFormat(lang, { day: 'numeric', month: 'short', year: other ? 'numeric' : undefined }).format(ms)}, ${time}`;
}

/** "2. April 2027" */
export const day = (at: number): string => new Intl.DateTimeFormat(lang, { day: 'numeric', month: 'long', year: 'numeric' }).format(inMs(at));

/** What follows "Läuft seit": "6 Tagen", "3 Std.", "12 Min." */
export function since(at: number, now = Date.now()): string {
  const gone = Math.max(0, now - inMs(at));
  const d = Math.floor(gone / DAY);
  if (d > 0) return d === 1 ? t('1 Tag') : t('{n} Tagen', { n: d });
  const h = Math.floor(gone / HOUR);
  return h > 0 ? t('{n} Std.', { n: h }) : t('{n} Min.', { n: Math.floor(gone / MIN) });
}

/** How long something ran: "unter 1 Sek.", "41 Sek.", "4 Min.", "2,5 Std." */
export function span(ms: number): string {
  if (ms < 1000) return t('unter 1 Sek.');
  const s = Math.round(ms / 1000);
  if (s < 90) return t('{n} Sek.', { n: s });
  return s < 5400 ? t('{n} Min.', { n: Math.round(s / 60) }) : t('{n} Std.', { n: new Intl.NumberFormat(lang, { maximumFractionDigits: 1 }).format(s / 3600) });
}
