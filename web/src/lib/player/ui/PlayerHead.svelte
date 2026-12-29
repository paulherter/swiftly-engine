<script lang="ts">
  import type { Snippet } from 'svelte';

  // The top line of the player (app: PlayerScreen.swift header, PlayerLayers.swift `PlayerMetric`): the title left, the round buttons
  // right. The place of the X stays free, the page draws the one X that also closes a menu.
  let { title, sub = '', live = false, off = false, scrubbing = false, children }: { title: string; sub?: string; live?: boolean; off?: boolean; scrubbing?: boolean; children?: Snippet } = $props();
</script>

<div class="topline" class:off inert={off}>
  <div class="who">
    <h1 class:film={!sub && !live}>{title}</h1>
    {#if sub}<p>{sub}</p>{/if}
  </div>
  <div class="buttons" class:hide={scrubbing} inert={scrubbing}>{@render children?.()}</div>
</div>

<style>
  .topline {
    position: absolute;
    inset: 0 0 auto;
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: var(--space-4);
    padding: max(var(--player-top), env(safe-area-inset-top)) calc(max(var(--player-side), env(safe-area-inset-right)) + var(--player-glass) + var(--player-gap)) 0 max(var(--player-side), env(safe-area-inset-left));
    transition: opacity var(--player-motion-in);
  }
  .topline.off {
    opacity: 0;
    pointer-events: none;
    transition: opacity var(--player-motion-out);
  }
  .who {
    min-width: var(--player-title-min);
  }
  h1,
  p {
    margin: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  h1 {
    font-size: var(--player-title);
    line-height: 1.2;
    font-weight: 600;
  }
  /* A film has no second line: larger and centred on the buttons. */
  h1.film {
    font-size: var(--player-title-film);
    line-height: var(--player-glass);
  }
  p {
    margin-top: var(--space-hair);
    font-size: var(--player-title-sub);
    line-height: 1.2;
    color: var(--player-text-sub);
  }
  .buttons {
    display: flex;
    flex: none;
    gap: var(--player-gap);
    transition: opacity var(--motion-press);
  }
  .buttons.hide {
    opacity: 0;
  }
  @media (max-width: 500px) {
    h1.film {
      font-size: var(--player-title);
    }
  }
</style>
