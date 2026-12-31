// The page before stays until this one is whole (state/visit.svelte.ts).
import { musicList } from '#lib/pages';
import { ahead } from '#lib/state/visit.svelte';

export const load = ({ params }: { params: { id: string } }) => ahead(musicList, params.id);
