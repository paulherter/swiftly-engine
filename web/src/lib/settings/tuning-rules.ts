// What an unusual graphics card or processor needs, on "Genauer einstellen" of the transcoding.
import type { Tuning } from '../api/admin';
import { t } from '../i18n';

/** What can be kept away from the card: formats it reads badly, and the work on the picture. */
export const offCard = (): [string, string][] => [
  ['h264', 'H.264'],
  ['hevc', 'HEVC'],
  ['hevc10', t('HEVC 10 Bit')],
  ['av1', 'AV1'],
  ['vp9', 'VP9'],
  ['mpeg2', 'MPEG-2'],
  ['toneMapOnCpu', t('HDR')],
  ['filtersOnCpu', t('Untertitel im Bild, Halbbilder')]
];
const WORK = ['toneMapOnCpu', 'filtersOnCpu'] as const;
export const offCardOf = (v: Tuning): string[] => [...(v.decodeOff ?? []), ...WORK.filter((k) => v[k])];
export const withOffCard = (v: Tuning, chosen: string[]): Tuning => ({ ...v, decodeOff: chosen.filter((k) => !(WORK as readonly string[]).includes(k)), toneMapOnCpu: chosen.includes('toneMapOnCpu'), filtersOnCpu: chosen.includes('filtersOnCpu') });

/** The steps of x264, from quick to careful. */
export const PRESETS = ['ultrafast', 'superfast', 'veryfast', 'faster', 'fast', 'medium'];
export const presetWord = (p: string): string => ({ ultrafast: t('Am schnellsten'), superfast: t('Schneller'), veryfast: t('Schnell'), faster: t('Ausgewogen'), fast: t('Gründlich'), medium: t('Am gründlichsten') })[p] ?? p;
export const QUALITY = [18, 20, 23, 26, 28];
/** The measure of x264 in words; a value between them keeps its number. */
export const qualityWord = (n: number): string => ({ 18: t('Sehr hoch'), 20: t('Hoch'), 23: t('Normal'), 26: t('Niedrig'), 28: t('Sehr niedrig') })[n] ?? `CRF ${n}`;
/** What the server takes when nobody says anything. */
export const AHEAD = 22;
export const PRESET = 'veryfast';
export const CRF = 23;

/** One value set, or null = back to automatic: then it is not named any more. */
export function withTuning<K extends keyof Tuning>(v: Tuning, key: K, value: Tuning[K] | null): Tuning {
  const { [key]: _, ...rest } = v;
  return value === null ? rest : { ...rest, [key]: value };
}

/** The rows somebody changed, for the count beside "Genauer einstellen"; null = automatic. */
export const ownTuning = (v: Tuning | undefined): unknown[] =>
  v ? [offCardOf(v).length || null, v.lowPowerOff || null, v.aheadSeconds ?? null, v.cpuPreset ?? null, v.cpuCrf ?? null, v.cpuThreads ?? null, v.card ?? null] : [];
