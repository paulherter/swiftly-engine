<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';

  // What a double click or double tap on one side did (app: PlayerScreen.swift `JumpMark`): a dark disc with the arrow and the sum.
  let { seconds }: { seconds: number } = $props();
</script>

<p class="mark" class:back={seconds < 0} aria-hidden="true">
  {#if seconds < 0}<Sign n="ccw" class="icon" />{:else}<Sign n="cw" class="icon" />{/if}
  <span class="num">{seconds > 0 ? '+' : '−'}{Math.abs(seconds)} s</span>
</p>

<style>
  .mark {
    position: absolute;
    top: 50%;
    right: 10%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--space-1);
    width: var(--player-seek-disc);
    height: var(--player-seek-disc);
    margin: calc(var(--player-seek-disc) / -2) 0 0;
    border-radius: 50%;
    background: var(--player-scrim-flat);
    font-size: var(--player-pill-type);
    font-weight: 600;
    pointer-events: none;
    animation: mark 700ms ease-out both;
  }
  .back {
    right: auto;
    left: 10%;
  }
  .mark :global(.icon) {
    width: var(--player-seek-icon);
    height: var(--player-seek-icon);
    scale: var(--player-symbol);
  }
  @keyframes mark {
    0% {
      opacity: 0;
      transform: scale(0.94);
    }
    15%,
    70% {
      opacity: 1;
      transform: none;
    }
    100% {
      opacity: 0;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    @keyframes mark {
      15%,
      70% {
        opacity: 1;
      }
    }
  }
</style>
