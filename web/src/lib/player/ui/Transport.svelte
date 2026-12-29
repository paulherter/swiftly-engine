<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import Loader from './Loader.svelte';
  import { SKIP_S } from '../logic';
  import { t } from '#lib/i18n';

  // Back, play, forward in the middle of the picture (app: PlayerControls.swift `SwiftlyPlayerTransport`). While the picture waits, the
  // ring stands in the place of the play symbol; the button stays clickable.
  let { paused, waiting = false, live = false, off = false, onplay, onskip }: { paused: boolean; waiting?: boolean; live?: boolean; off?: boolean; onplay: () => void; onskip: (seconds: number) => void } = $props();
  let back = $state(0);
  let forward = $state(0);
</script>

<div class="transport" class:off={off && !waiting}>
  {#if !live}
    <button class="skip" class:gone={off} inert={off} data-cue-avoid aria-label={t('10 Sekunden zurück')} onclick={() => (back++, onskip(-SKIP_S))}>
      {#key back}<span class="turn" class:left={back > 0}><Sign n="ccw" ten class="icon" /></span>{/key}
    </button>
  {/if}
  <button class="play" data-cue-avoid aria-label={paused ? t('Abspielen') : t('Pause')} aria-busy={waiting} onclick={onplay}>
    {#if waiting}<Loader />{:else if paused}<Sign n="play" class="icon" />{:else}<Sign n="pause" class="icon" />{/if}
  </button>
  {#if !live}
    <button class="skip" class:gone={off} inert={off} data-cue-avoid aria-label={t('10 Sekunden vor')} onclick={() => (forward++, onskip(SKIP_S))}>
      {#key forward}<span class="turn" class:right={forward > 0}><Sign n="cw" ten class="icon" /></span>{/key}
    </button>
  {/if}
</div>

<style>
  .transport {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: var(--player-transport-gap);
    pointer-events: none;
    transition: opacity var(--player-motion-in);
  }
  .transport.off {
    opacity: 0;
    transition: opacity var(--player-motion-out);
  }
  button {
    position: relative;
    display: grid;
    place-items: center;
    pointer-events: auto;
    color: var(--color-text-primary);
    transition:
      transform var(--motion-press),
      opacity var(--player-motion-in);
  }
  .off button,
  .gone {
    pointer-events: none;
  }
  .gone {
    opacity: 0;
  }
  button:active {
    transform: scale(0.97);
  }
  button:focus-visible {
    outline: 2px solid var(--color-accent-base);
    border-radius: 50%;
  }
  .play {
    width: var(--player-play-box);
    height: var(--player-play-box);
  }
  .play :global(.icon) {
    width: var(--player-play-icon);
    height: var(--player-play-icon);
    scale: var(--player-symbol);
  }
  .skip {
    width: var(--player-skip-box);
    height: var(--player-skip-box);
  }
  .skip :global(.icon) {
    width: var(--player-skip-icon);
    height: var(--player-skip-icon);
    scale: var(--player-symbol);
  }
  .turn {
    display: grid;
  }
  .left {
    animation: turn-left 300ms ease-out;
  }
  .right {
    animation: turn-right 300ms ease-out;
  }
  @keyframes turn-left {
    40% {
      transform: rotate(-24deg);
    }
  }
  @keyframes turn-right {
    40% {
      transform: rotate(24deg);
    }
  }
  @media (max-width: 500px) {
    .transport {
      gap: var(--player-transport-gap-phone);
    }
    .play {
      width: var(--player-play-box-phone);
      height: var(--player-play-box-phone);
    }
    .play :global(.icon) {
      width: var(--player-play-icon-phone);
      height: var(--player-play-icon-phone);
    }
    .skip {
      width: var(--player-skip-box-phone);
      height: var(--player-skip-box-phone);
    }
    .skip :global(.icon) {
      width: var(--player-skip-icon-phone);
      height: var(--player-skip-icon-phone);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    button:active {
      transform: none;
    }
    .turn {
      animation: none;
    }
  }
</style>
