<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import Sign, { type SignName } from './Sign.svelte';

  // The round glass button of the top row. `small` is the player's 40. Children stand in for the sign (the profile's letter or picture).
  type Props = { n?: SignName; label: string; href?: string; small?: boolean; dot?: boolean; children?: Snippet; el?: HTMLButtonElement } & HTMLButtonAttributes;
  let { n, label, href, small = false, dot = false, children, el = $bindable(), class: cls = '', ...rest }: Props = $props();
</script>

{#snippet inner()}
  {#if children}{@render children()}{:else if n}<Sign {n} />{/if}
  {#if dot}<i class="s-new"></i>{/if}
{/snippet}

{#if href}
  <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
  <a class="s-glass s-round {cls}" class:s-small={small} {href} aria-label={label} title={small ? label : undefined}>{@render inner()}</a>
{:else}
  <button bind:this={el} type="button" class="s-glass s-round {cls}" class:s-small={small} aria-label={label} title={small ? label : undefined} {...rest}>{@render inner()}</button>
{/if}
