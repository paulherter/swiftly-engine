import { v1 } from '../api/client';
import type { Item, SeasonEpisode } from '../api/types';

/** Seen before: shown at once when one comes back to the season. */
const seen = new Map<string, SeasonEpisode[]>();
const keyOf = (tmdbId: number, season: number) => `${tmdbId} ${season}`;

/** The episodes of a season as the catalogue has them; undefined until they were asked for. */
export const knownSeason = (tmdbId: number, season: number): SeasonEpisode[] | undefined => seen.get(keyOf(tmdbId, season));
/** Asks again; what was there before stays when that fails, null when there was nothing. */
export async function readSeason(tmdbId: number, season: number): Promise<SeasonEpisode[] | null> {
  const list = await v1.discoverSeason(tmdbId, season).catch(() => null);
  if (list) seen.set(keyOf(tmdbId, season), list);
  return list ?? seen.get(keyOf(tmdbId, season)) ?? null;
}

/** What of the season is not among `items`. Nothing when one of them has no number: it could be any of them. */
export function missingOf(items: readonly Item[], list: readonly SeasonEpisode[]): SeasonEpisode[] {
  if (items.some((e) => !e.episodeNumber)) return [];
  return list.filter((a) => a.number > 0 && !items.some((e) => a.number >= e.episodeNumber! && a.number <= Math.max(e.episodeNumber!, e.episodeNumberEnd ?? 0)));
}

export type Row = { key: string } & ({ item: Item; away?: undefined } | { item?: undefined; away: SeasonEpisode });
/** Both kinds in one row, a missing one before the first that comes after it; the order of `items` stays. The keys are unique as long as the ids are. */
export function inOrder(items: readonly Item[], away: readonly SeasonEpisode[]): Row[] {
  const rest = [...away].sort((a, b) => a.number - b.number).map((a, n): Row => ({ key: `away ${n}`, away: a }));
  const rows: Row[] = [];
  for (const item of items) {
    while (rest.length && item.episodeNumber && rest[0]!.away!.number < item.episodeNumber) rows.push(rest.shift()!);
    rows.push({ key: item.id, item });
  }
  return [...rows, ...rest];
}
