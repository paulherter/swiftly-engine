// Soulseek and Usenet are there only while the server's music switch is on. Whether this person has a music library is asked before the
// settings decide who may see the page, so a reload stays here.
import { error } from '@sveltejs/kit';
import { features } from '#lib/state/features.svelte';
import { musicFlag } from '#lib/state/music.svelte';

export async function load() {
  await features.known();
  if (!features.musicFetch) error(404, 'Not found');
  if (!musicFlag.available) await musicFlag.refresh();
}
