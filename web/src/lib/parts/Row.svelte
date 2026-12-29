<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import { isPath } from './path';
  import Sign, { type SignName } from './Sign.svelte';

  // A row of a sheet, 52 high. kind: item (sign, two lines), choice (value and an arrow), switch, pick (a ring that fills; `mixed`: some of what is
  // below it).
  type Props = { kind?: 'item' | 'choice' | 'switch' | 'pick'; title: string; sub?: string; n?: SignName; value?: string; on?: boolean | 'mixed'; arrow?: SignName; tail?: Snippet } & Omit<HTMLButtonAttributes, 'value' | 'title'>;
  let { kind = 'item', title, sub, n, value, on = false, arrow, tail, ...rest }: Props = $props();
  // Up and down: a menu opens here, as in the rows of the settings.
  const way = $derived(arrow ?? (rest['aria-haspopup'] === 'menu' ? 'updown' : 'right'));
</script>

<button type="button" class="s-srow" class:s-pickrow={kind === 'pick'} role={kind === 'switch' ? 'switch' : kind === 'pick' ? 'checkbox' : undefined} aria-checked={kind === 'switch' || kind === 'pick' ? on : undefined} {...rest}>
  {#if n}<Sign {n} />{/if}
  <span><b>{title}</b>{#if sub}<small>{sub}</small>{/if}</span>
  {#if kind === 'choice'}<span class="s-val" class:s-path={isPath(value)}><bdi>{value}</bdi></span><Sign n={way} />
  {:else if kind === 'switch'}<span class="s-sw"><i></i></span>
  {:else if kind === 'pick'}{#if value}<small>{value}</small>{:else if on === 'mixed'}<i class="s-some"></i>{:else}<Sign n={on ? 'checkC' : 'circle'} />{/if}{/if}
  {@render tail?.()}
</button>
