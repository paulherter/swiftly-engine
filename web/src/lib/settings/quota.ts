// The offered limits for requests; a saved one that is not offered joins the list. '' = no limit.
import { t } from '../i18n';

const sorted = (offered: number[], saved: number | null) => [...new Set(saved ? [...offered, saved] : offered)].sort((a, b) => a - b);
export const counts = (saved: number | null): [string, string][] => [['', t('Kein Limit')], ...sorted([1, 2, 3, 5, 10, 20], saved).map((n): [string, string] => [String(n), String(n)])];
export const spans = (saved: number): [string, string][] => sorted([1, 7, 14, 30], saved).map((n) => [String(n), n === 1 ? t('1 Tag') : t('{n} Tage', { n })]);
const after = (offered: number[], saved: number) => sorted(offered, saved).map((n): [number, string] => [n, n === 1 ? t('Nach 1 Tag') : t('Nach {n} Tagen', { n })]);
/** After how many days without a sign of the download a request is given up. */
export const stuckAfter = (saved: number) => after([3, 7, 14, 30], saved);
