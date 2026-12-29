<script lang="ts">
  import { resolve } from '$app/paths';
  import Sign from '../../parts/Sign.svelte';
  import { genreSign, genreTone } from './genre-look';
  // The genres as low tiles, each in its own fixed colour (app: WideGenreTile).
  let { names }: { names: string[] } = $props();
</script>

<div class="s-genres">
  {#each names as g (g)}<a class="s-c" style:background="var(--color-genre-{genreTone(g)})" href="{resolve('/music/albums')}?genre={encodeURIComponent(g)}"><b>{g}</b><Sign n={genreSign(g)} /></a>{/each}
</div>
