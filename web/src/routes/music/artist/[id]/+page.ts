// The page before stays until this one is whole (state/visit.svelte.ts). What is missing here comes behind it.
import { artistPage, warmArtist } from '#lib/pages';
import { ahead, taken } from '#lib/state/visit.svelte';

export const load = async ({ params }: { params: { id: string } }) => {
  await ahead(artistPage, params.id);
  const page = taken(artistPage, params.id);
  if (page?.kind === 'ready') warmArtist(page.data.artist.mbid);
};
