import { lang } from './i18n';

/** "2 Std. 33 Min." / "2 h 33 min" from milliseconds. */
export function duration(ms: number | undefined): string {
  if (!ms || ms <= 0) return '';
  const total = Math.max(1, Math.round(ms / 60000));
  const h = Math.floor(total / 60);
  const m = total % 60;
  const [hu, mu] = lang === 'de' ? ['Std.', 'Min.'] : ['h', 'min'];
  return h > 0 ? (m > 0 ? `${h} ${hu} ${m} ${mu}` : `${h} ${hu}`) : `${m} ${mu}`;
}

export function size(bytes: number): string {
  const gb = bytes / 1024 ** 3;
  const f = new Intl.NumberFormat(lang, { maximumFractionDigits: 1 });
  if (gb >= 1024) return `${f.format(gb / 1024)} TB`;
  return gb >= 1 ? `${f.format(gb)} GB` : `${f.format(bytes / 1024 ** 2)} MB`;
}

/**
 * How much some of these things are, in one unit and with the same decimals for all of them: each is rounded once and the sums are made of
 * the rounded numbers, so what a person adds up on the screen is right (3,2 + 16,8 = 20,0). From 1000 GB on it is TB with one decimal, and
 * there a sum may be a tenth off. '' for nothing.
 */
export function sharedSize(all: number[]): (some: { bytes: number }[]) => string {
  const [unit, name] = all.reduce((n, b) => n + b, 0) >= 1024 ** 3 ? [1024 ** 3, 'GB'] : [1024 ** 2, 'MB'];
  const real = all.filter((b) => b > 0);
  let digits = 1;
  // A small thing beside big ones gets its decimals, at most three.
  while (digits < 3 && real.some((b) => Math.round((b / unit) * 10 ** digits) < 1)) digits++;
  const one = 10 ** digits;
  const steps = (b: number) => (b > 0 ? Math.max(1, Math.round((b / unit) * one)) : 0);
  const shown = real.every((b) => steps(b) % one === 0) ? 0 : digits;
  const f = new Intl.NumberFormat(lang, { minimumFractionDigits: shown, maximumFractionDigits: shown });
  const tb = new Intl.NumberFormat(lang, { minimumFractionDigits: 1, maximumFractionDigits: 1 });
  return (some) => {
    const n = some.reduce((a, s) => a + steps(s.bytes), 0);
    if (name === 'GB' && n >= 1000 * one) return `${tb.format(n / one / 1024)} TB`;
    return n ? `${f.format(n / one)} ${name}` : '';
  };
}

export function count(n: number): string {
  return new Intl.NumberFormat(lang).format(n);
}

/** "62 %", in English "62%". */
export const percent = (n: number | string): string => (lang === 'de' ? `${n} %` : `${n}%`);

/** "20:15", in both languages: the guide and its narrow columns count the same way. */
export const hourText = (ms: number): string => new Date(ms).toLocaleTimeString(lang, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });

/** Share of the runtime already watched, 0..100, or null when nothing is in progress. */
export function progress(positionMs: number | undefined, runtimeMs: number | undefined): number | null {
  if (!positionMs || !runtimeMs || runtimeMs <= 0 || positionMs <= 0) return null;
  return Math.min(100, Math.round((positionMs / runtimeMs) * 100));
}

/** The query of the current screen. With the hash router it sits inside the hash (`#/search?q=x`), not in `url.search`. */
export function queryParam(url: { hash: string; search: string }, name: string): string {
  const at = url.hash.indexOf('?');
  return new URLSearchParams(at >= 0 ? url.hash.slice(at + 1) : url.search).get(name) ?? '';
}
