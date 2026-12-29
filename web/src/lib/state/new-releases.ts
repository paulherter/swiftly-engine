import { v1 } from '../api/client';
import type { NewReleases } from '../api/music';
import { ApiError } from '../api/core';
import type { Load } from './load';

// "Neu erschienen" asks an outside service (MusicBrainz) and may answer 429. A good answer is kept for the whole session, so
// opening /music again does not ask again; a failed one is never kept (the row shows its own retry), and one call runs at a time.
let kept: NewReleases | null = null;
let running: Promise<Load<NewReleases>> | null = null;

export function cachedReleases(): NewReleases | null {
  return kept;
}

export function forgetReleases() {
  kept = null;
  running = null;
}

export function loadReleases(ask: () => Promise<NewReleases> = () => v1.newReleases()): Promise<Load<NewReleases>> {
  if (kept) return Promise.resolve({ kind: 'ready', data: kept });
  running ??= ask()
    .then((data): Load<NewReleases> => {
      // A throttled answer (empty, with a retry hint) is not kept: the next ask may get the real row.
      if (data.retryAfterSecs === undefined) kept = data;
      return { kind: 'ready', data };
    })
    .catch((e): Load<NewReleases> => (e instanceof ApiError && e.kind === 'offline' ? { kind: 'offline' } : { kind: 'error', message: '' }))
    .finally(() => (running = null));
  return running;
}
