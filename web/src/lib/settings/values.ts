// What stands on the right of the rows of the server in the list. Every page keeps its own value fresh; this is the first look.
import { admin, type RequestSource, type UpdateInfo } from '../api/admin';
import { v1 } from '../api/client';
import { count } from '../format';
import { t } from '../i18n';
import { withoutShelves } from '../state/shelves';
import { place } from './place.svelte';
import { sourceName } from './wish';

export const watching = (n: number): string => (n === 0 ? '' : n === 1 ? t('1 schaut') : t('{n} schauen', { n }));
export const senders = (n: number): string => (n === 0 ? '' : n === 1 ? t('1 Sender') : t('{n} Sender', { n: count(n) }));
/** The version that waits, or ''. */
export const newerVersion = (u: UpdateInfo): string => (u.available && ['outdated', 'failed', 'needs_image'].includes(u.state ?? '') ? (u.latest ?? '') : '');

/** Who takes the requests, for the row on the left and the pages below it. */
export function takenBy(source: RequestSource): string {
  place.wish = source === 'builtin';
  return (place.values.requests = sourceName(source));
}

/** A value that does not come leaves its row without one. */
export function loadValues(): void {
  const put = (path: string, run: Promise<string>) => void run.then((v) => (place.values[path] = v), () => undefined);
  put('overview', admin.overview().then((o) => watching(o.playing.length + (o.liveTv ?? 0))));
  put('libraries', admin.libraries().then((l) => String(withoutShelves(l).length)));
  put('people', admin.users().then((p) => String(p.length)));
  put('livetv', v1.liveInfo().then((l) => senders(l.channels)));
  put('requests', admin.requests().then((r) => takenBy(r.source)));
  put('system', admin.update().then((u) => (newerVersion(u) ? t('Update') : '')));
}
