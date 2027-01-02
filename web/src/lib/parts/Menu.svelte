<script lang="ts" module>
  import type { SignName } from './Sign.svelte';
  /** `on` true or false makes the row a choice, true is the one in force (a tick); without it the row is something to do. */
  export type MenuRow = 'line' | { n?: SignName; label: string; dev?: string; on?: boolean; warn?: boolean; off?: boolean; href?: string; pick?: () => void };
  export type MenuOptions = { title: string; sub?: string; rows: MenuRow[] };
</script>

<script lang="ts">
  import { isPath, keepEnd } from './path';
  import Pop from './Pop.svelte';
  import Sign from './Sign.svelte';

  // The one menu. Opened with openMenu() (menu.ts).
  let { anchor, title, sub, rows, close }: MenuOptions & { anchor: HTMLElement; close: (back?: boolean) => void } = $props();
  function pick(r: Exclude<MenuRow, 'line'>) {
    close(!r.href);
    r.pick?.();
  }
</script>

{#snippet inner(r: Exclude<MenuRow, 'line'>)}{#if r.on || r.n}<Sign n={r.on ? 'tick' : r.n!} />{:else if r.on === false}<i class="s-g"></i>{/if}<span class="s-lbl" use:keepEnd={r.label}>{r.label}{#if r.dev}<small class="s-dev">{r.dev}</small>{/if}</span>{/snippet}

<Pop {anchor} label={title} {close}>
  <h3>{title}{#if sub}<small>{sub}</small>{/if}</h3>
  {#each rows as r, i (i)}
    {#if r === 'line'}<hr />
    {:else if r.href && !r.off}
      <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
      <a role="menuitem" aria-label={isPath(r.label) ? r.label : undefined} href={r.href} {.../^https?:/.test(r.href) ? { target: '_blank', rel: 'noopener noreferrer' } : {}} class:s-warn={r.warn} onclick={() => pick(r)}>{@render inner(r)}</a>
    {:else}
      <button type="button" role={r.on === undefined ? 'menuitem' : 'menuitemradio'} aria-checked={r.on} aria-label={isPath(r.label) ? r.label : undefined} disabled={r.off} class:s-warn={r.warn} onclick={() => pick(r)}>{@render inner(r)}</button>
    {/if}
  {/each}
</Pop>
