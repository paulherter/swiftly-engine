<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import Slide from '#lib/parts/Slide.svelte';
  import GlassButton from './GlassButton.svelte';
  import { t } from '#lib/i18n';

  // The browser's volume. The app's player has no such button (the system has the volume), so it is one more of its round glass buttons,
  // with the shared volume line that opens under it. `onhold`: the line is pulled.
  let { volume, muted, onvolume, onmute, onhold }: { volume: number; muted: boolean; onvolume: (v: number) => void; onmute: () => void; onhold: (on: boolean) => void } = $props();

  let open = $state(false);
  let box: HTMLElement;
  let held = false;
  const level = $derived(muted ? 0 : volume);
  function pull(v: number | null) {
    held = v !== null;
    onhold(held);
    if (v !== null) onvolume(v);
    else if (!box.matches(':hover')) open = false;
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="vol"
  bind:this={box}
  onpointerenter={(e) => e.pointerType === 'mouse' && (open = true)}
  onpointerleave={() => !held && (open = false)}
  onfocusin={() => (open = true)}
  onfocusout={(e) => !e.currentTarget.contains(e.relatedTarget as Node) && (open = false)}
>
  <GlassButton label={level === 0 ? t('Ton an') : t('Ton aus')} onclick={onmute}>
    {#if level === 0}<Sign n="mute" class="icon" />{:else}<Sign n="speaker" class="icon" />{/if}
  </GlassButton>
  <div class="drop" class:open>
    <div class="well"><Slide label={t('Lautstärke')} value={level} level upright onset={onvolume} onmove={pull} /></div>
  </div>
</div>

<style>
  .vol {
    position: relative;
  }
  .drop {
    position: absolute;
    top: 100%;
    left: 0;
    width: 100%;
    padding-top: var(--player-gap);
    opacity: 0;
    transform: scale(0.94);
    transform-origin: top center;
    pointer-events: none;
    transition:
      opacity var(--motion-menu),
      transform var(--motion-menu);
  }
  .drop.open {
    opacity: 1;
    transform: none;
    pointer-events: auto;
  }
  .well {
    display: flex;
    flex-direction: column-reverse;
    align-items: center;
    gap: var(--player-gap);
    padding: var(--space-3) 0 var(--space-4);
    border-radius: var(--radius-pill);
    background: linear-gradient(var(--color-glass-lift), var(--color-glass-lift)), var(--color-glass-tint);
    -webkit-backdrop-filter: var(--player-blur);
    backdrop-filter: var(--player-blur);
  }
  /* The player stands in full size in every window. */
  .well :global(.s-sl) {
    --line: var(--player-track);
    --line-held: var(--player-volume-held);
    --knob: var(--player-volume-knob);
    flex: none;
    width: 100%;
    height: var(--player-volume-track);
  }
  .well :global(.s-pc) {
    min-width: 0;
    font-size: var(--player-menu-small);
    font-weight: 600;
    text-align: center;
  }
  .well :global(.s-sl:focus-visible) {
    outline: none;
  }
  .well:has(:global(.s-sl:focus-visible)) {
    outline: 2px solid var(--color-accent-base);
  }
  @media (prefers-reduced-motion: reduce) {
    .drop {
      transform: none;
    }
  }
</style>
