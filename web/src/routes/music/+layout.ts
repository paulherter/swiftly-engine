// The music half needs a server that names its pages (an older one hides them); else its addresses are like any other that does not exist.
import { error } from '@sveltejs/kit';
import { features } from '#lib/state/features.svelte';

export async function load() {
  await features.known();
  if (!features.musicPages) error(404, 'Not found');
}
