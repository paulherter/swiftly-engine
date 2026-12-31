// The page before stays until this one is whole (state/visit.svelte.ts). One seen before opens at once.
import { redirect } from '@sveltejs/kit';
import { queryParam } from '#lib/format';
import { forget, recall } from '#lib/state/load';
import { ahead, renew, taken } from '#lib/state/visit.svelte';
import { itemPage, pageKey } from '#lib/title/detail';
import { placeOf } from '#lib/title/outside';

export async function load({ params, url }: { params: { id: string }; url: URL }) {
  const key = pageKey(params.id, queryParam(url, 'r'));
  const before = recall(`item:${key}`);
  // A title that was not here can have come since.
  if (before && !placeOf(params.id)) return;
  await (before ? renew : ahead)(itemPage, key);
  const s = taken(itemPage, key);
  if (s?.kind !== 'ready' || !s.data.to) return;
  forget(`item:${key}`);
  redirect(307, s.data.to);
}
