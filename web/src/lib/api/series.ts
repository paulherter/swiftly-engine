// TODO(engine-field): an episode carries only parentId (the season); the Player gets seriesId/seriesName with it.
// Until the engine sends them, the web looks up season -> series once per season and remembers the answer.
import { v1 } from './client';
import type { Item } from './types';
import type { SeriesRef } from '../home-rules';

const seasonToSeries = new Map<string, Promise<SeriesRef | undefined>>();

export function seriesOfSeason(seasonId: string): Promise<SeriesRef | undefined> {
  let p = seasonToSeries.get(seasonId);
  if (!p) {
    p = v1
      .item(seasonId)
      .then((s) => (s.parentId ? v1.item(s.parentId) : undefined))
      .then((s) => (s ? { id: s.id, title: s.title, rev: s.rev, images: s.images } : undefined))
      .catch(() => (seasonToSeries.delete(seasonId), undefined));
    seasonToSeries.set(seasonId, p);
  }
  return p;
}

/** The series of every episode in `items`, by episode id. A failed lookup leaves the episode out. */
export async function seriesOf(items: Item[]): Promise<Record<string, SeriesRef>> {
  const out: Record<string, SeriesRef> = {};
  await Promise.all(
    items.filter((i) => i.kind === 'episode' && i.parentId).map(async (i) => {
      const r = await seriesOfSeason(i.parentId as string);
      if (r) out[i.id] = r;
    })
  );
  return out;
}
