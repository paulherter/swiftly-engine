import { withProgress, type MusicRequest, type RequestRef } from '../api/music';
import type { events } from './events';
import { follow, newer, type Needs } from './request-live';

/** What a request for music on a page still waits for. Its percent is not told on the socket, so a page that shows one asks. */
export const needsOfMusic = (r: Pick<MusicRequest, 'state' | 'progress'>): Needs => (r.state === 'processing' && r.progress !== undefined ? 'soon' : ['pending', 'approved', 'processing', 'partially_available'].includes(r.state) ? 'news' : 'off');

/** Puts what the engine said into a list, newest first. Somebody else's request only shows to who manages them, or where it already stood. */
export function put(list: MusicRequest[], got: MusicRequest, who: { id?: string; manage?: boolean }): MusicRequest[] {
  const was = list.find((r) => r.id === got.id);
  if (was) return list.map((r) => (r === was ? newer(was, got) : r));
  if (!who.manage && got.userId !== who.id) return list;
  return [got, ...list].sort((a, b) => b.createdAt - a.createdAt);
}

/** Keeps the requests for music on an open page as they are on the server, as `follow` does it for films. */
export function followMusic(o: { look: () => Promise<void>; now: () => (Pick<RequestRef, 'state'> & Pick<MusicRequest, 'progress'>)[]; told: (r: MusicRequest) => void; gone?: (id: string) => void }, link?: Pick<typeof events, 'up' | 'hold' | 'on' | 'onLink'>): { stop: () => void } {
  const needs = () => {
    const l = o.now().map(needsOfMusic);
    return l.includes('soon') ? 'soon' : l.includes('news') ? 'news' : 'off';
  };
  return follow<MusicRequest>({ type: 'music_request', look: o.look, needs, told: (r) => o.told(withProgress(r)), gone: o.gone }, link);
}
