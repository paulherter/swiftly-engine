<script lang="ts">
  // The player's loading ring (app: Shared/Loader.swift `Loader`): a short accent arc on a faint ring, one turn in 0.9 s.
  // `small` is the ring of a list row that is still being read.
  let { small = false }: { small?: boolean } = $props();
</script>

<span class="loader" class:small aria-hidden="true"></span>

<style>
  .loader {
    display: block;
    width: var(--player-loader);
    height: var(--player-loader);
    border: var(--player-loader-line) solid var(--color-accent-quiet);
    border-top-color: var(--color-accent-base);
    border-radius: 50%;
    animation: turn var(--player-motion-spin);
  }
  .small {
    width: var(--player-spinner);
    height: var(--player-spinner);
    border-width: 2px;
  }
  @keyframes turn {
    to {
      transform: rotate(360deg);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .loader {
      animation: none;
    }
  }
</style>
