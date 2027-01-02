// What the scrobbling section shows for one link, as one state (never loose flags).
import type { ScrobbleLink } from './api/scrobbling';

export type LinkState = 'unlinked' | 'active' | 'paused' | 'error';

/** `error` = the server switched the link off and kept a reason; the person links again. */
export function linkState(l: Pick<ScrobbleLink, 'linked' | 'enabled' | 'lastError'>): LinkState {
  if (!l.linked) return l.lastError ? 'error' : 'unlinked';
  if (l.lastError && !l.enabled) return 'error';
  return l.enabled ? 'active' : 'paused';
}

/** Without the administrator's key a service is there only for the administrator, to set it up. */
export const visibleLinks = (all: readonly ScrobbleLink[], admin = false): ScrobbleLink[] => all.filter((l) => l.service === 'listenbrainz' || l.available || admin);

/** A pasted token without blanks and line breaks; null when nothing is left. */
export const cleanToken = (raw: string): string | null => raw.replace(/\s+/g, '') || null;
