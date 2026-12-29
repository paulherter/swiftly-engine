<script lang="ts">
  import type { Snippet } from 'svelte';
  import { t } from '#lib/i18n';

  // The time row over the glass buttons (app: PlayerBar.swift): the time that ran, the timeline, the time left. Both times keep the
  // room of "88:88:88", so the line never moves; a phone gives that room to the line.
  let { ran, left, showEnd, ontoggle, children }: { ran: string; left: string; showEnd: boolean; ontoggle: () => void; children: Snippet } = $props();
</script>

<div class="times num">
  <span class="ran">{ran}</span>
  {@render children()}
  <button class="left" aria-label={showEnd ? t('Zeit übrig zeigen') : t('Endzeit zeigen')} onclick={ontoggle}>{left}</button>
</div>

<style>
  .times {
    display: flex;
    align-items: center;
    gap: var(--player-time-gap);
    height: var(--player-time-row);
    font-size: var(--player-time-type);
    font-weight: 600;
    white-space: nowrap;
  }
  .ran {
    width: var(--player-time-left);
  }
  .left {
    min-width: var(--player-time-right);
    height: 100%;
    text-align: right;
    font: inherit;
  }
  .left:focus-visible {
    outline: 2px solid var(--color-accent-base);
    border-radius: var(--radius-small);
  }
  @media (max-width: 700px), (max-height: 500px) {
    .ran {
      width: auto;
      min-width: var(--player-time-left-phone);
    }
    .left {
      min-width: var(--player-time-right-phone);
    }
  }
</style>
