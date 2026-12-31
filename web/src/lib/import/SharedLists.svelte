<script lang="ts">
  // How many playlists others could see on the old server. Here only their owners do.
  import { t } from '../i18n';
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import { num } from './words';
  let { n = 0 }: { n?: number } = $props();
</script>

{#if n}
  <Cells><Cell n="playlist" title={t('Geteilte Wiedergabelisten')} sub={t('Die sieht hier nur, wem sie gehören.')} value={num(n)} /></Cells>
{/if}
