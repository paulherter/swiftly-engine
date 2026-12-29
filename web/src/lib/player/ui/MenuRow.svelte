<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import type { Snippet } from 'svelte';

  // One row of a player menu (app: PlayerSheetContent.swift `SwiftlyPlayerSheetListRow`): a choice with its check, or, with `icon`, a
  // setting that reads its value while its choices stand beside it. The chosen one lies on a quiet fill.
  let { label, tech = '', value = '', on, icon, disabled = false, onclick }: { label: string; /** behind the name of a track: "AAC · 5.1" */ tech?: string; value?: string; on: boolean; icon?: Snippet; disabled?: boolean; onclick: () => void } = $props();
</script>

<button class="menu-row" class:on class:setting={!!icon} {disabled} role={icon ? 'tab' : 'menuitemradio'} aria-selected={icon ? on : undefined} aria-checked={icon ? undefined : on} {onclick}>
  <span class="mark" class:check={!icon}>{#if icon}{@render icon()}{:else if on}<Sign n="tick" class="icon" />{/if}</span>
  <span class="label" class:split={!!tech}><span class="name">{label}</span>{#if tech}<span class="tech">{' · '}{tech}</span>{/if}</span>
  {#if value}<span class="value" class:small={!icon}>{value}</span>{/if}
</button>

<style>
  .menu-row {
    display: flex;
    flex: none;
    align-items: center;
    gap: var(--player-menu-gap);
    width: 100%;
    height: var(--player-menu-row);
    padding: 0 var(--player-menu-pad);
    border-radius: var(--player-menu-radius);
    font-size: var(--player-menu-type);
    font-weight: 500;
    text-align: left;
    transition: background-color var(--motion-press);
  }
  .on,
  .setting {
    font-weight: 600;
  }
  .on,
  .menu-row:active:not(:disabled) {
    background: var(--player-fill-quiet);
  }
  .menu-row:disabled {
    color: var(--player-text-dim);
    cursor: default;
  }
  .menu-row:focus-visible {
    outline: 2px solid var(--color-accent-base);
    outline-offset: -2px;
  }
  .mark {
    display: grid;
    flex: none;
    place-items: center;
    width: var(--player-menu-check);
  }
  .mark :global(.icon) {
    width: var(--player-menu-glyph);
    height: var(--player-menu-glyph);
  }
  .setting:not(.on) .mark {
    color: var(--player-text-segment);
  }
  .check {
    color: var(--color-accent-base);
  }
  .check :global(.icon) {
    width: var(--player-menu-mark);
    height: var(--player-menu-mark);
  }
  .label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tech {
    font-weight: 500;
    color: var(--player-text-dim);
  }
  .value {
    max-width: 55%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
    color: var(--player-text-dim);
  }
  .setting.on .value {
    color: inherit;
  }
  .small {
    font-size: var(--player-menu-small);
  }
  @media (hover: hover) and (pointer: fine) {
    .menu-row:hover:not(:disabled) {
      background: var(--player-fill-quiet);
    }
  }
</style>
