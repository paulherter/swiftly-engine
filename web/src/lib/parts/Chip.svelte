<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import Sign, { type SignName } from './Sign.svelte';

  import { poster } from '../ui/poster';

  // A glass chip, 32 high. `on` lights it in the accent; leave it out for a chip that only opens something.
  let { n, logo, on, children, ...rest }: { n?: SignName; /** a picture of the engine's outside route in front */ logo?: string; on?: boolean; children: Snippet } & HTMLButtonAttributes = $props();
</script>

<button type="button" class="s-glass s-chip" aria-pressed={on} {...rest}>{#if n}<Sign {n} />{/if}{#if logo}<span class="logo s-c" aria-hidden="true" use:poster={{ path: logo, size: 'logo' }}></span>{/if}{@render children()}</button>

<style>
  .logo {
    --r: var(--r-s);

    flex: none;
    width: var(--p-20);
    height: var(--p-20);
    margin-left: calc(-1 * var(--p-6));
    background: var(--color-surface-control) center / cover;
  }
</style>
