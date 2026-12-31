<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { ErrorNumber } from '#lib/api/core';
  import type { SignName } from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';

  // Why nothing plays (app: StatusPage.swift): the state every page uses, on the player's own ground with the red light from the top.
  let { n, title, text = '', number, children }: { n: SignName; title: string; text?: string; number?: ErrorNumber; children: Snippet } = $props();
</script>

<div class="status s-full"><State {n} {title} {text} {number} ways={children} alert /></div>

<style>
  .status {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    background: radial-gradient(60% var(--p-540) at 50% 0, color-mix(in srgb, var(--color-status-error) 20%, transparent), transparent) var(--color-surface-base);
    animation: arrive var(--motion-page);
  }
  .status > :global(.s-state) {
    position: relative;
  }
  @keyframes arrive {
    from {
      opacity: 0;
    }
  }
</style>
