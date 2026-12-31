<script lang="ts">
  import { personHref } from '../../outside-music';

  // The people on a song or an album: every name is a way of its own, to the page here or to the one of an artist who is not here.
  // `here`: whose page it stands on. `or`: what is said when nobody has a page.
  let { people, here = '', or = '' }: { people: { id?: string; libraryArtistId?: string; mbid?: string; name: string }[]; here?: string; or?: string } = $props();
  const mine = (p: (typeof people)[number]) => !!here && [p.id, p.libraryArtistId, p.mbid].includes(here);
</script>

<!-- eslint-disable svelte/no-navigation-without-resolve -->
{#each people as p, n (`${p.name} ${n}`)}{@const to = mine(p) ? '' : personHref(p)}{n ? ', ' : ''}{#if to}<a href={to}>{p.name}</a>{:else}{p.name}{/if}{:else}{or}{/each}
