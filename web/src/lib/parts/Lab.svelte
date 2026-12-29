<script lang="ts">
  import type { Snippet } from 'svelte';
  // A name over a field in a sheet, with something small on the right.
  let { name, right, children }: { name: string; right?: string; children: Snippet } = $props();
</script>

<div class="s-lab"><span>{name}{#if right}<span>{right}</span>{/if}</span>{@render children()}</div>
