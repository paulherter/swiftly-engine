<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import type { Snippet } from 'svelte';
  import { cubicOut } from 'svelte/easing';
  import GlassButton from './GlassButton.svelte';
  import { t } from '#lib/i18n';

  // Every menu of the player is this one glass over the whole picture (app: PlayerSheet.swift `SwiftlyPlayerFullMenu`). The glass only
  // fades; what stands on it fades and grows from 0.94. The X is the player's own and stays where it is, the head leaves its place free.
  let { title, back, onclose, bar, children }: {
    title: string;
    /** A page below the first one: the round chevron before its title. */
    back?: () => void;
    onclose: () => void;
    /** A head of its own instead of the title (episodes and chapters). */
    bar?: Snippet;
    children: Snippet;
  } = $props();

  let menu: HTMLElement | undefined = $state();
  $effect(() => menu?.focus({ preventScroll: true }));

  const still = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
  const glass = (_: Element, o: { out?: boolean }) => ({ duration: still() ? 140 : o.out ? 210 : 380, easing: cubicOut, css: (k: number) => `opacity: ${k}` });
  const content = (_: Element, o: { out?: boolean }) => {
    const calm = still();
    return { duration: calm ? 140 : o.out ? 210 : 380, easing: cubicOut, css: (k: number) => `opacity: ${k}${calm ? '' : `; transform: scale(${0.94 + 0.06 * k})`}` };
  };

  // Up and down walk the rows of a list.
  function walk(e: KeyboardEvent) {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    const rows = [...(menu?.querySelectorAll<HTMLElement>('.menu-row:not(:disabled)') ?? [])];
    if (!rows.length) return;
    e.preventDefault();
    e.stopPropagation();
    const at = rows.indexOf(document.activeElement as HTMLElement);
    rows[e.key === 'ArrowDown' ? (at + 1) % rows.length : (at <= 0 ? rows.length : at) - 1].focus();
  }

  // A pull down on the empty glass or the head closes (90 px).
  let from: number | null = null;
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<div
  class="menu"
  role="dialog"
  aria-modal="true"
  aria-label={title}
  tabindex="-1"
  bind:this={menu}
  onclick={(e) => e.stopPropagation()}
  onkeydown={walk}
  onpointerdown={(e) => (from = e.pointerType !== 'mouse' && !(e.target as Element).closest('[data-scrolls]') ? e.clientY : null)}
  onpointerup={(e) => (from !== null && e.clientY - from > 90 && onclose(), (from = null))}
>
  <div class="glass-sheet" in:glass|global={{}} out:glass|global={{ out: true }}></div>
  <div class="stand" in:content|global={{}} out:content|global={{ out: true }}>
    <header>
      {#if bar}
        {@render bar()}
      {:else}
        {#if back}<GlassButton label={t('Zurück')} onclick={back}><Sign n="left" class="icon" /></GlassButton>{/if}
        <h2>{title}</h2>
      {/if}
    </header>
    <div class="body">{@render children()}</div>
  </div>
</div>

<style>
  .menu {
    position: absolute;
    inset: 0;
    z-index: 3;
    outline: none;
    color: var(--color-text-on-glass);
    touch-action: none;
  }
  /* Past the picture's edges: a blur that ends on the edge leaves a sharp strip there. */
  .glass-sheet {
    position: absolute;
    inset: calc(-1 * var(--space-8));
    background: var(--player-glass-menu);
    -webkit-backdrop-filter: var(--player-blur-menu);
    backdrop-filter: var(--player-blur-menu);
  }
  .stand {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    padding: max(var(--player-top), env(safe-area-inset-top)) max(var(--player-side), env(safe-area-inset-right), env(safe-area-inset-left)) max(var(--player-top), env(safe-area-inset-bottom));
  }
  header {
    display: flex;
    flex: none;
    align-items: center;
    gap: var(--space-3);
    height: var(--player-glass);
    margin-bottom: var(--space-4);
    padding-right: calc(var(--player-glass) + var(--player-gap));
  }
  h2 {
    margin: 0;
    font-size: var(--player-menu-title);
    font-weight: 600;
  }
  .body {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-height: 0;
  }
  @media (prefers-reduced-transparency: reduce) {
    .glass-sheet {
      background: var(--player-glass-solid);
      -webkit-backdrop-filter: none;
      backdrop-filter: none;
    }
  }
</style>
