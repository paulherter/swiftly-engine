// "Genauer einstellen": the values the server takes by itself and somebody with an unusual setup can set. Each list starts with
// "Automatisch" and, beside it, what the server took; null stands for it.
import { t } from '../i18n';

export const byItself = (taken: string): string => t('Automatisch · {value}', { value: taken });

/** The choices of one value: automatic first, then what is offered, and a saved one that is not among them. */
export function detailList<T extends string | number | boolean>(automatic: T, offered: readonly T[], own: T | null, word: (v: T) => string): [T | null, string][] {
  const all = own !== null && !offered.includes(own) ? [...offered, own] : [...offered];
  if (all.every((v) => typeof v === 'number')) all.sort((a, b) => Number(a) - Number(b));
  return [[null, byItself(word(automatic))], ...all.map((v): [T, string] => [v, word(v)])];
}

/** What the row that leads there says: nothing while all is automatic. */
export const detailNote = (own: readonly unknown[]): string => {
  const n = own.filter((v) => v !== null && v !== undefined).length;
  return n === 0 ? '' : n === 1 ? t('1 geändert') : t('{n} geändert', { n });
};
