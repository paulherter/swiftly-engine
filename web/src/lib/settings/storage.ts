// How much room the server takes and what is left, out of the lights of its health.
import type { AdminHealth } from '../api/admin';
import { size } from '../format';

type Lights = AdminHealth['lights'];
const mb = (l: Lights, id: string, arg: string): string => {
  const n = l.find((x) => x.id === id)?.args?.[arg];
  return n && Number.isFinite(Number(n)) ? size(Number(n) * 1024 ** 2) : '';
};
/** '' = the server does not say. */
export const room = (l: Lights) => ({ free: mb(l, 'disk', 'mb'), database: mb(l, 'database', 'size'), cache: mb(l, 'cache', 'used'), bad: l.some((x) => x.id === 'disk' && ['degraded', 'broken'].includes(x.status)) });
