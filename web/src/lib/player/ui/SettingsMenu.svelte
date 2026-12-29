<script lang="ts">
  import Sign, { type SignName } from '#lib/parts/Sign.svelte';
  import { buildPage, type Level, type MenuInput, type Row } from '../menus';
  import MenuRow from './MenuRow.svelte';
  import MenuRows from './MenuRows.svelte';
  import { t } from '#lib/i18n';

  // "Einstellungen" (app: PlayerMenuSheets.swift `PlayerSettingsContent`): the settings with their values left, the choices of the
  // chosen one right. The first row is open when the menu opens.
  let { input, onpick }: { input: MenuInput; onpick: (id: string) => void } = $props();
  const ICON: Partial<Record<Level, SignName>> = { speed: 'gauge', sleep: 'moon', picture: 'full', quality: 'bars', version: 'film' };
  const rows = $derived(buildPage('options', input, t).rows.filter((r): r is Extract<Row, { kind: 'nav' }> => r.kind === 'nav'));
  let chosen = $state<Level | null>(null);
  const open = $derived(chosen ?? rows[0].id);
</script>

<div class="scroll" data-scrolls>
  <div class="pair">
    <div class="list" role="tablist" aria-orientation="vertical">
      {#each rows as r (r.id)}
        {@const n = ICON[r.id]}
        <MenuRow label={r.label} value={r.value} on={r.id === open} onclick={() => (chosen = r.id)}>
          {#snippet icon()}{#if n}<Sign {n} class="icon" />{/if}{/snippet}
        </MenuRow>
      {/each}
    </div>
    {#key open}
      <div class="list choices" role="menu"><MenuRows rows={buildPage(open, input, t).rows} {onpick} /></div>
    {/key}
  </div>
</div>

<style>
  .scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    scrollbar-width: none;
    touch-action: pan-y;
  }
  .pair {
    display: flex;
    justify-content: center;
    gap: var(--player-menu-column);
  }
  .list {
    flex: 1;
    min-width: 0;
    max-width: var(--player-menu-list);
  }
  .choices {
    animation: show var(--motion-select);
  }
  @keyframes show {
    from {
      opacity: 0;
    }
  }
  @media (min-width: 700px) and (min-height: 700px) {
    .pair {
      align-items: flex-start;
      padding-top: calc(50vh - var(--player-menu-above));
    }
  }
  @media (max-width: 599px) {
    .pair {
      flex-direction: column;
      gap: var(--player-menu-stack);
    }
    .list {
      max-width: none;
    }
  }
</style>
