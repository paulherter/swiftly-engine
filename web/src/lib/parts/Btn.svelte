<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import Sign, { type SignName } from './Sign.svelte';

  // The buttons with a word. main: white, 52 high (44 `compact`); side: the quiet surface; word: a bare word in the accent.
  // `done` 0..1 draws the watched part in the button, `busy` a circle instead of the word.
  type Props = { kind?: 'main' | 'side' | 'word'; n?: SignName; href?: string; compact?: boolean; full?: boolean; quiet?: boolean; busy?: boolean; done?: number; children: Snippet } & HTMLButtonAttributes;
  let { kind = 'main', n, href, compact = false, full = false, quiet = false, busy = false, done, children, disabled, class: extra = '', ...rest }: Props = $props();
  const cls = $derived(
    [kind === 'main' ? 's-main-btn s-c' : kind === 'side' ? 's-side-btn s-c' : 's-word', 's-press', compact && 's-compact', full && 's-play-btn', quiet && 's-quiet', extra].filter(Boolean).join(' ')
  );
</script>

{#snippet inner()}
  {#if busy}<i class="s-spin s-dark" aria-hidden="true"></i><span class="s-gone">{@render children()}</span>{:else}{#if n}<Sign {n} />{/if}{@render children()}{/if}
  {#if done}<i class="s-done"><i style="transform: scaleX({Math.min(1, done)})"></i></i>{/if}
{/snippet}

{#if href && !disabled}
  <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
  <a class={cls} {href} {.../^https?:/.test(href) ? { target: '_blank', rel: 'noopener' } : {}}>{@render inner()}</a>
{:else}
  <button type="button" class={cls} disabled={disabled || busy} aria-busy={busy || undefined} {...rest}>{@render inner()}</button>
{/if}
