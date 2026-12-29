<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';

  // The player's one glass control (app: PlayerRow.swift `SwiftlyPlayerCircle` and `SwiftlyPlayerPill`): round with a symbol, or with
  // `text` a pill with the symbol and its name. Flat glass: blur and tint only, no edge, no shadow.
  let { label, text = '', children, ...rest }: { label: string; text?: string; children: Snippet } & HTMLButtonAttributes = $props();
</script>

<button type="button" class="glass-button" class:worded={!!text} aria-label={label} title={text ? undefined : label} {...rest}>
  {@render children()}{#if text}<span class="word">{text}</span>{/if}
</button>

<style>
  .glass-button {
    display: grid;
    place-items: center;
    flex: none;
    width: var(--player-glass);
    height: var(--player-glass);
    border-radius: var(--radius-pill);
    background: linear-gradient(var(--color-glass-lift), var(--color-glass-lift)), var(--color-glass-tint);
    -webkit-backdrop-filter: var(--player-blur);
    backdrop-filter: var(--player-blur);
    color: var(--color-text-on-glass);
    transition: transform var(--motion-press);
  }
  .glass-button :global(.icon) {
    width: var(--player-glyph);
    height: var(--player-glyph);
    /* A symbol of the app is drawn 1.12 times its point size; the room it takes stays the point size. */
    scale: var(--player-symbol);
    stroke-width: 1.9;
  }
  .worded {
    display: inline-flex;
    align-items: center;
    gap: var(--player-gap);
    width: auto;
    height: var(--player-pill-height);
    padding: 0 var(--player-pill-trail) 0 var(--player-pill-lead);
    font-size: var(--player-pill-type);
    font-weight: 600;
    white-space: nowrap;
  }
  .worded :global(.icon) {
    width: var(--player-glyph-pill);
    height: var(--player-glyph-pill);
  }
  .glass-button:active,
  .glass-button[aria-pressed='true'] {
    background: linear-gradient(var(--player-fill-pressed), var(--player-fill-pressed)), var(--color-glass-tint);
  }
  .glass-button:active {
    transform: scale(0.97);
  }
  .glass-button:disabled {
    opacity: 0.35;
    cursor: default;
  }
  .glass-button:focus-visible {
    outline: 2px solid var(--color-accent-base);
    outline-offset: 2px;
  }
  @media (hover: hover) and (pointer: fine) {
    .glass-button:hover:not(:disabled) {
      background: linear-gradient(var(--player-fill-pressed), var(--player-fill-pressed)), var(--color-glass-tint);
    }
  }
  /* The iPhone's pills are smaller than its round buttons. */
  @media (max-width: 700px), (max-height: 500px) {
    .worded {
      gap: var(--space-chip-gap);
      height: var(--player-pill-height-phone);
      padding: 0 var(--player-pill-trail-phone) 0 var(--player-pill-lead-phone);
      font-size: var(--player-pill-type-phone);
    }
    .worded :global(.icon) {
      width: var(--player-glyph-pill-phone);
      height: var(--player-glyph-pill-phone);
    }
  }
  /* Only the three of the bar (`data-half`) lack the room for their symbols there. */
  @media (max-width: 380px) {
    .worded[data-half] :global(.icon) {
      display: none;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .glass-button:active {
      transform: none;
    }
  }
  @media (prefers-reduced-transparency: reduce) {
    .glass-button {
      background: var(--player-glass-solid);
      -webkit-backdrop-filter: none;
      backdrop-filter: none;
    }
  }
</style>
