import { v1 } from '../api/client';
import type { TopArtists } from '../api/music';
import type { Load } from './load';

// "Beliebte Künstler" comes from an outside chart (the engine caches it for a day). A good answer is kept for the whole session;
// a failed one is never kept and never shown as an error: the row simply stays away. One call runs at a time.
let kept: TopArtists | null = null;
let running: Promise<Load<TopArtists>> | null = null;

export const cachedTopArtists = (): TopArtists | null => kept;

export function forgetTopArtists() {
  kept = null;
  running = null;
}

export function loadTopArtists(ask: () => Promise<TopArtists> = () => v1.topArtists()): Promise<Load<TopArtists>> {
  if (kept) return Promise.resolve({ kind: 'ready', data: kept });
  running ??= ask()
    .then((data): Load<TopArtists> => {
      if (data.available && data.items.length > 0) kept = data;
      return { kind: 'ready', data };
    })
    .catch((): Load<TopArtists> => ({ kind: 'error', message: '' }))
    .finally(() => (running = null));
  return running;
}
