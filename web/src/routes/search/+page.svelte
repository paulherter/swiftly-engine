<script lang="ts">
  import { inMusic } from '#lib/nav.svelte';
  import MusicFind from '#lib/ui/music/MusicFind.svelte';
  import Films from './Films.svelte';
  // One field, two halves: each looks in its own.
</script>

{#if inMusic()}<MusicFind />{:else}<Films />{/if}
