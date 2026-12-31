// The page before stays until this one is whole (state/visit.svelte.ts). One seen before opens at once.
import { redirect } from '@sveltejs/kit';
import { recall } from '#lib/state/load';
import { ahead, taken } from '#lib/state/visit.svelte';
import { itemPage } from '#lib/title/detail';

export async function load({ params }: { params: { id: string } }) {
  if (recall(`item:${params.id}`)) return;
  await ahead(itemPage, params.id);
  const s = taken(itemPage, params.id);
  if (s?.kind === 'ready' && s.data.to) redirect(307, s.data.to);
}
