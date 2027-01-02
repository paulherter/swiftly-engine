// What the server found out about its graphics cards, and its smaller copies, in words.
import type { DeviceReport, HardwareView, OptimizedVersion } from '../api/admin';
import { lang, t } from '../i18n';

const CODECS = [['h264', 'H.264'], ['hevc8', 'HEVC'], ['hevc10', 'HEVC 10-bit'], ['av1', 'AV1'], ['vp9', 'VP9']] as const;
export function codecs(d: Pick<DeviceReport, 'caps'>, side: 'dec' | 'enc'): string {
  const l = CODECS.filter(([k]) => d.caps[k][side] !== 'no').map(([, n]) => n);
  return l.length ? l.join(', ') : t('Nichts');
}
const HINTS: Record<string, string> = {
  device_not_openable: 'Der Server darf die Grafikkarte nicht öffnen. Gib dem Container Zugriff auf /dev/dri.',
  gpu_hung: 'Die Grafikkarte blieb bei der Prüfung hängen. Was sie nicht geschafft hat, übernimmt der Prozessor. Erst „Nochmal prüfen“ versucht es wieder.',
  cache_not_writable: 'Nicht geprüft: Der Server kann im Cache-Ordner nichts speichern. Prüfe dort Platz und Rechte.',
  driver_failed: 'Der Treiber der Grafikkarte startet nicht.',
  opencl_missing: 'Für die Farbumrechnung fehlt OpenCL im Container.',
  nvenc_session_limit: 'Die Grafikkarte erlaubt nur wenige Umwandlungen gleichzeitig.'
};
/** Why a card does not work; '' when there is simply none. */
export const cardProblem = (hint: string | null | undefined): string => (!hint || hint === 'no_render_node' ? '' : t(HINTS[hint] ?? 'Die Hardware-Prüfung hat ein Problem gemeldet.'));

/** The row "Grafikkarte": the card in use, else why there is none. */
export function cardName(hw: HardwareView | null): string {
  if (!hw) return '';
  if (hw.testing) return t('Wird geprüft …');
  const all = hw.report?.devices ?? [];
  const d = all.find((x) => x.method) ?? all[0];
  return d ? (d.name ?? d.vendor) : t('Keine');
}
export const cardTrouble = (hw: HardwareView | null): string | undefined => cardProblem(hw?.report?.hint ?? hw?.report?.devices.find((d) => d.errors.length && !d.method)?.errors[0]?.hint) || undefined;

/** Offered numbers as a list; the saved one joins them when it is another. */
export const numbers = (offered: number[], saved: number, word: (n: number) => string): [number, string][] => [...new Set([...offered, saved])].sort((a, b) => a - b).map((n) => [n, word(n)]);

/** Two names, or how many it is for. */
export const forWhom = (people: [string, string][], chosen: string[]): string =>
  !chosen.length ? t('Niemand') : chosen.length > 2 ? t('{n} Personen', { n: chosen.length }) : people.filter(([id]) => chosen.includes(id)).map(([, name]) => name).join(', ');

/** What is finished and how much room it takes, and what went wrong. */
export function copyCount(l: Pick<OptimizedVersion, 'state' | 'bytes'>[]): { ready: number; bytes: number; failed: number } {
  const ready = l.filter((v) => v.state === 'ready');
  return { ready: ready.length, bytes: ready.reduce((n, v) => n + v.bytes, 0), failed: l.length - ready.length };
}

/** "1080p und 720p". */
export const heights = (levels: number[]): string => new Intl.ListFormat(lang).format(levels.map((h) => `${h}p`));
