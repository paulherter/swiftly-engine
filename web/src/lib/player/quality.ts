// The quality a person chooses in the player: the file as it is, or a limit the server converts for (the steps of the app).
import type { MediaFile, PlanResponse } from '../api/types';
import type { QualityLevel } from './engine/types';
import { levelsOn } from './levels-on';
import { planLimit } from './logic';

/** The steps in kbit/s, best first. */
export const QUALITY_STEPS = [40_000, 20_000, 8_000, 4_000] as const;
/** `undefined`: nobody chose, the measured line decides. 0: the original, whatever the line. Negative: a picture size (-1080). Else the limit in kbit/s. */
export type Quality = number | undefined;
const KEY = 'swiftly.player.quality';

export function readQuality(storage?: Pick<Storage, 'getItem'>): Quality {
  try {
    const v = (storage ?? localStorage).getItem(KEY);
    if (v === null) return undefined;
    if (!levelsOn()) return [0, ...QUALITY_STEPS].find((s) => String(s) === v);
    return /^-[1-9]\d{2,3}$/.test(v) ? Number(v) : [0, ...QUALITY_STEPS, 2000, 1000].find((s) => String(s) === v);
  } catch {
    return undefined;
  }
}
export function writeQuality(v: Quality, storage?: Pick<Storage, 'setItem' | 'removeItem'>): void {
  try {
    if (v === undefined) (storage ?? localStorage).removeItem(KEY);
    else (storage ?? localStorage).setItem(KEY, String(v));
  } catch {
    /* no storage: the choice lasts until the page closes */
  }
}

/** The limit the server is asked for. */
export const askedLimit = (q: Quality, lineKbps: number | undefined): number | undefined => (q === undefined ? lineKbps : q > 0 ? q : undefined);

/** What a file needs in kbit/s; undefined when its length is not known. */
export const fileKbps = (f: Pick<MediaFile, 'size' | 'durationMs'> | undefined, durationMs = f?.durationMs): number | undefined => (f?.size && durationMs ? Math.round((f.size * 8) / durationMs) : undefined);

/** The steps that make this file smaller. */
export const stepsBelow = (kbps: number | undefined): number[] => (kbps ? QUALITY_STEPS.filter((s) => s < kbps) : []);

type Ran = Pick<PlanResponse, 'method' | 'reasons' | 'url'>;
/** Why a limit makes the server convert: the file is above it, or nobody knows what the file needs. */
const RATE = ['bitrate_too_high', 'bitrate_unknown'];
export const forRate = (p: Ran): boolean => p.method === 'transcode' && p.reasons.some((r) => RATE.includes(r));

/** Nothing but the rate speaks against the file as it is. */
export const onlyRate = (p: Ran): boolean => p.reasons.every((r) => RATE.includes(r));

/** What really runs: 0 = the original quality, a number = converted for that limit. */
export const running = (p: Ran): number | undefined => (forRate(p) ? planLimit(p.url) : 0);

/** Whether the server converts video for this person, as far as this plan tells; undefined = it does not say. */
export function converts(p: Ran): boolean | undefined {
  if (p.method === 'transcode') return true;
  return p.reasons.some((r) => RATE.includes(r) || r === 'transcoding_off' || r === 'transcoding_not_allowed') ? false : undefined;
}

/** The best level of a ladder of prepared versions that keeps to the limit (their real rate is a little above their name), else the smallest. */
export function levelFor(levels: QualityLevel[], kbps: number): number {
  const at = levels.map((l, n) => [l.bitrateKbps, n] as const).sort((a, b) => b[0] - a[0]);
  return (at.find(([k]) => k <= kbps * 1.05) ?? at.at(-1))?.[1] ?? -1;
}

/** The level that is this step, or -1 when the list has none. */
export function stepLevel(levels: QualityLevel[], kbps: number): number {
  return levels.findIndex((l) => Math.abs(l.bitrateKbps - kbps) <= kbps * 0.05);
}

export const stepName = (kbps: number): string => `${kbps < 1000 ? kbps / 1000 : Math.round(kbps / 1000)} Mbps`;
