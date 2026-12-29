<script lang="ts">
  import { getContext, type Snippet } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import { t } from '../i18n';
  import { isPath } from './path';
  import Sign, { type SignName } from './Sign.svelte';

  // A row of the settings, 52 high: sign, name, a small line, the value, and what follows it.
  // With onclick or href it is a button; `end` go (arrow) or menu (up-down); `on` makes it a switch. `head` stands in for the sign (a face, a picture).
  // `id` is what the search of the settings leads to.
  // In the window of the settings (context `s-win`, look: `.s-win` in parts.css) a menu is a button field with the value, and a row that does
  // something has a field with the `verb`: without one the row is that button alone, '' = none.
  type Props = {
    n?: SignName; title: string; sub?: string; value?: string; end?: 'go' | 'menu'; on?: boolean; href?: string;
    tone?: 'add' | 'kill' | 'nix' | 'dim'; badSub?: boolean; badValue?: boolean; seg?: boolean; verb?: string;
    head?: Snippet; tail?: Snippet; children?: Snippet; el?: HTMLButtonElement;
  } & Omit<HTMLButtonAttributes, 'value' | 'title'>;
  let { n, title, sub, value, end, on, href, tone, badSub = false, badValue = false, seg = false, verb, head, tail, children, el = $bindable(), onclick, class: extra = '', ...rest }: Props = $props();
  const win = getContext<(() => boolean) | undefined>('s-win');
  const acts = $derived(!!win?.() && (href ? tone === 'add' : !!onclick) && on === undefined && end !== 'menu' && rest['aria-haspopup'] !== 'menu' && verb !== '');
  const does = $derived(verb ?? (tone === 'add' ? t('Hinzufügen') : tone === 'kill' ? t('Entfernen') : end === 'go' && value ? t('Ändern') : title));
  const lone = $derived(acts && does === title);
  const cls = $derived(['s-cell', !n && !head && 's-bare', on !== undefined && 's-has-sw', seg && 's-has-seg', tone && `s-${tone}`, lone && 's-lone', extra].filter(Boolean).join(' '));
</script>

{#snippet word()}{#if value && !(acts && value === does)}<span class="s-cv" class:s-bad={badValue} class:s-path={isPath(value)}><bdi>{value}</bdi></span>{/if}{/snippet}
{#snippet inner()}
  {#if head}<span class="s-cn">{@render head()}</span>{:else if n}<span class="s-cn s-cs"><Sign {n} /></span>{/if}
  <span class="s-ct"><b>{title}</b>{#if sub}<small class:s-bad={badSub}>{sub}</small>{/if}{@render children?.()}</span>
  {#if end === 'menu'}<span class="s-pick">{#if !value && verb && win?.()}<span aria-hidden="true">{verb}</span>{:else}{@render word()}{/if}<Sign n="updown" /></span>
  {:else}
    {@render word()}
    {#if on !== undefined}<span class="s-sw"><i></i></span>{/if}
    {#if acts}{#if !lone}<span class="s-pick" aria-hidden="true">{does}</span>{/if}
    {:else}
      {@render tail?.()}
      {#if end}<Sign n="right" />{/if}
    {/if}
  {/if}
{/snippet}

{#if href}
  <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
  <a class={cls} {href} id={rest.id}>{@render inner()}</a>
{:else if onclick}
  <button bind:this={el} type="button" class={cls} role={on !== undefined ? 'switch' : undefined} aria-checked={on} aria-haspopup={end === 'menu' ? 'menu' : undefined} {onclick} {...rest}>{@render inner()}</button>
{:else}
  <div class={cls} id={rest.id}>{@render inner()}</div>
{/if}
