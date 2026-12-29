<script lang="ts">
  // The pages under one of the list, as rows.
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import { href, visiblePages } from './pages';
  let { path }: { path: string } = $props();
  const below = $derived(visiblePages().filter((p) => p.path.startsWith(`${path}/`)));
</script>

{#if below.length}<Cells>{#each below as p (p.path)}<Cell title={p.title} href={href(p.path)} end="go" />{/each}</Cells>{/if}
