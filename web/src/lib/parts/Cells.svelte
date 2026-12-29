<script lang="ts">
  import type { Snippet } from 'svelte';
  // A group of settings rows under a small name, a line of help below it where one is needed.
  let { title, foot, children }: { title?: string; foot?: string; children: Snippet } = $props();
</script>

<section class="s-cells">{#if title}<h3>{title}</h3>{/if}<div class="s-card s-c">{@render children()}</div>{#if foot}<p>{foot}</p>{/if}</section>
