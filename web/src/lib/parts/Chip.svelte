<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import Sign, { type SignName } from './Sign.svelte';

  // A glass chip, 32 high. `on` lights it in the accent; leave it out for a chip that only opens something.
  let { n, on, children, ...rest }: { n?: SignName; on?: boolean; children: Snippet } & HTMLButtonAttributes = $props();
</script>

<button type="button" class="s-glass s-chip" aria-pressed={on} {...rest}>{#if n}<Sign {n} />{/if}{@render children()}</button>
