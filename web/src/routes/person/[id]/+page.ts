// The page before stays until this one is whole (state/visit.svelte.ts).
import { personPage } from '#lib/pages';
import { ahead } from '#lib/state/visit.svelte';

export const load = ({ params }: { params: { id: string } }) => ahead(personPage, params.id);
