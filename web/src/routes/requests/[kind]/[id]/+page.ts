// The page before stays until this one is whole (state/visit.svelte.ts). A title that is here opens its page in the library at once.
import { redirect } from '@sveltejs/kit';
import { queryParam } from '#lib/format';
import { recall } from '#lib/state/load';
import { ahead, taken } from '#lib/state/visit.svelte';
import { outsideKey, outsidePage } from '#lib/title/outside';

export async function load({ params, url }: { params: { kind: string; id: string }; url: URL }) {
  const key = outsideKey(params.kind, params.id, queryParam(url, 'r'));
  if (recall(`outside:${key}`)) return;
  await ahead(outsidePage, key);
  const s = taken(outsidePage, key);
  if (s?.kind === 'ready' && s.data !== 'off' && s.data.to) redirect(307, s.data.to);
}
