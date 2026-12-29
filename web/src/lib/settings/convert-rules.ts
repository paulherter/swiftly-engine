// What the server found out about its graphics cards, in words.
import type { DeviceReport } from '../api/admin';
import { t } from '../i18n';

const CODECS = [['h264', 'H.264'], ['hevc8', 'HEVC'], ['hevc10', 'HEVC 10-bit'], ['av1', 'AV1'], ['vp9', 'VP9']] as const;
export function codecs(d: Pick<DeviceReport, 'caps'>, side: 'dec' | 'enc'): string {
  const l = CODECS.filter(([k]) => d.caps[k][side] !== 'no').map(([, n]) => n);
  return l.length ? l.join(', ') : t('Nichts');
}
const HINTS: Record<string, string> = {
  device_not_openable: 'Der Server darf die Grafikkarte nicht öffnen. Gib dem Container Zugriff auf /dev/dri.',
  driver_failed: 'Der Treiber der Grafikkarte startet nicht.',
  opencl_missing: 'Für die Farbumrechnung fehlt OpenCL im Container.',
  nvenc_session_limit: 'Die Grafikkarte erlaubt nur wenige Umwandlungen gleichzeitig.'
};
/** Why a card does not work; '' when there is simply none. */
export const cardProblem = (hint: string | null | undefined): string => (!hint || hint === 'no_render_node' ? '' : t(HINTS[hint] ?? 'Die Hardware-Prüfung hat ein Problem gemeldet.'));

/** Offered numbers as a list; the saved one joins them when it is another. */
export const numbers = (offered: number[], saved: number, word: (n: number) => string): [number, string][] => [...new Set([...offered, saved])].sort((a, b) => a - b).map((n) => [n, word(n)]);
