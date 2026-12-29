<script lang="ts">
  import type { Snippet } from 'svelte';
  import Part from '../parts/Sheet.svelte';
  // The sheet for contents that bring their own rows without an edge; new sheets take parts/Sheet.svelte.
  let { title, close, children, label, end }: { title: string; close: () => void; children: Snippet; label?: string; end?: Snippet } = $props();
</script>

<Part {title} {close} {label} {end}><div class="body">{@render children()}</div></Part>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: var(--p-16);
    padding: var(--p-8) var(--p-20) var(--p-20);
  }
</style>
