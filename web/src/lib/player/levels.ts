// The qualities of a film as one list from the server (`levels` of the plan): the file, other files of the same film, prepared copies,
// and what would be converted. The player moves between them by itself, or stays on the one that was chosen.
import type { PlanLevel } from '../api/types';
import { stepName, type Quality } from './quality';

/** The level behind an address of the list. */
export function levelId(url: string): string | undefined {
  const [path, query] = url.split('?');
  const file = /\/levels\/([^/]+)\/main\.m3u8$/.exec(path);
  if (file) return `file:${file[1]}`;
  const made = /\/optimized\/(\d+)p\/index\.m3u8$/.exec(path);
  if (made) return `prepared:${made[1]}`;
  const live = path.endsWith('/transcode/main.m3u8') && new URLSearchParams(query).get('maxKbps');
  return live ? `live:${live}` : undefined;
}

/** What is remembered of a chosen level for the next film: the original, a picture size (negative), or the rate of a conversion. */
export const choiceOf = (l: PlanLevel): number => (l.kind === 'original' ? 0 : l.kind === 'live' ? l.bitrateKbps : -rank(l.name));

const RANKS: Record<string, number> = { '4K': 2160 };
const rank = (name: string): number => RANKS[name] ?? (parseInt(name, 10) || 0);

/** The level a remembered choice means in this film: the best one that is no bigger, else the smallest. */
export function chosen(levels: PlanLevel[], q: Quality): PlanLevel | undefined {
  if (q === undefined) return undefined;
  if (q === 0) return levels.find((l) => l.kind === 'original');
  // The size is there by this name: what lies there goes before what is converted.
  if (q < 0) return levels.find((l) => l.kind !== 'live' && rank(l.name) === -q) ?? levels.find((l) => rank(l.name) <= -q) ?? levels.at(-1);
  return levels.find((l) => l.bitrateKbps <= q * 1.05) ?? levels.at(-1);
}

/** The level a line begins on (the server orders its list by the same rule). */
export const startLevel = (levels: PlanLevel[], lineKbps: number | undefined): PlanLevel | undefined => levels.find((l) => l.bitrateKbps <= (lineKbps || 5000) * 0.8) ?? levels.at(-1);

/** What a level is called in the menu. Two of one size differ by their rate. */
export function levelRow(l: PlanLevel, all: PlanLevel[]): { label: string; detail?: string } {
  if (l.kind === 'live' || !l.name) return { label: stepName(l.bitrateKbps) };
  const twins = all.filter((x) => x.kind !== 'live' && x.name === l.name).length > 1;
  return { label: l.name, detail: twins ? stepName(l.bitrateKbps) : undefined };
}

const KEY = 'swiftly.player.follow';
/** Whether the automatic may change while the film plays. Off: it picks once, at the start. */
export function readFollow(storage?: Pick<Storage, 'getItem'>): boolean {
  try {
    return (storage ?? localStorage).getItem(KEY) !== '0';
  } catch {
    return true;
  }
}
export function writeFollow(on: boolean, storage?: Pick<Storage, 'setItem' | 'removeItem'>): void {
  try {
    if (on) (storage ?? localStorage).removeItem(KEY);
    else (storage ?? localStorage).setItem(KEY, '0');
  } catch {
    /* no storage: it lasts until the page closes */
  }
}
