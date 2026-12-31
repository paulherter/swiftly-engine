<script lang="ts">
  // A trailer on the net as a tile among the extras, for a title that is here and for one that is not. The press opens YouTube in a tab of its own; nothing is loaded from there before.
  import type { Item, NetTrailer } from '../api/types';
  import { heroPicture } from '../detail-rules';
  import { t } from '../i18n';
  import Art from './Art.svelte';
  import { poster } from './poster';

  let { trailer, item, backdrop = null }: { trailer: NetTrailer; item: Item; /** of a title that is not here: its wide picture in the catalogue */ backdrop?: string | null } = $props();
  const kind = $derived(heroPicture(item.images));
</script>

<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
<a class="tile" href={trailer.url} target="_blank" rel="noopener noreferrer">
  <div class="pic s-c land ex out" use:poster={{ path: backdrop, size: 'wide' }}>
    <Art has={!!kind} id={item.id} kind={kind ?? 'primary'} width={480} of={item} symbol="film" />
  </div>
  <div class="tt"><b>{trailer.name || t('Trailer')}</b><span>{t('Trailer auf YouTube')}</span></div>
</a>

<style>
  .out {
    background-position: center;
    background-size: cover;
  }

  .out:global(.has-art) > :global(*) {
    display: none;
  }
</style>
