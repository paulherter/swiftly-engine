<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import { buildPage, type MenuInput } from '../menus';
  import GlassButton from './GlassButton.svelte';
  import Loader from './Loader.svelte';
  import MenuCaption from './MenuCaption.svelte';
  import MenuRows from './MenuRows.svelte';
  import { t } from '#lib/i18n';

  // "Untertitel & Ton" (app: PlayerMenuSheets.swift `PlayerTracksContent`): both lists side by side, on the phone one under the other, the tools at the foot.
  let { input, onpick, onlook, onsearch }: { input: MenuInput; onpick: (id: string) => void; onlook: () => void; /** only who may add subtitles to the server */ onsearch?: () => void } = $props();
  const audio = $derived(buildPage('tracks', { ...input, tab: 'audio' }, t).rows);
  const subs = $derived(buildPage('tracks', { ...input, tab: 'subs' }, t).rows);
</script>

<div class="lists" data-scrolls>
  <section>
    <MenuCaption text={t('Ton')} />
    {#if audio.length}
      <div class="list" role="menu" aria-label={t('Ton')} data-scrolls><MenuRows rows={audio} {onpick} /></div>
    {:else}
      <p class="wait"><Loader small />{t('Spuren werden geladen …')}</p>
    {/if}
  </section>
  <section>
    <MenuCaption text={t('Untertitel')} />
    <div class="list" role="menu" aria-label={t('Untertitel')} data-scrolls><MenuRows rows={subs} {onpick} /></div>
  </section>
</div>
<div class="tools" data-scrolls>
  <GlassButton label={t('Aussehen')} text={t('Aussehen')} onclick={onlook}><Sign n="aa" class="icon" /></GlassButton>
  {#if onsearch}<GlassButton label={t('Untertitel suchen')} text={t('Untertitel suchen')} onclick={onsearch}><Sign n="mag" class="icon" /></GlassButton>{/if}
</div>

<style>
  .lists {
    display: flex;
    flex: 1;
    justify-content: center;
    gap: var(--player-menu-column);
    min-height: 0;
  }
  section {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
    max-width: var(--player-menu-list);
    max-height: 100%;
  }
  .list {
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    scrollbar-width: none;
    touch-action: pan-y;
  }
  .wait {
    display: flex;
    align-items: center;
    gap: var(--player-menu-gap);
    height: var(--player-menu-row);
    margin: 0;
    padding: 0 var(--player-menu-pad);
    font-size: var(--player-menu-type);
    font-weight: 500;
    color: var(--player-text-dim);
  }
  .tools {
    display: flex;
    flex: none;
    gap: var(--player-gap);
    margin-top: var(--space-tight-mid);
    overflow-x: auto;
    scrollbar-width: none;
    touch-action: pan-x;
  }
  /* A tall screen: both captions on one line, at the same height as in the settings. */
  @media (min-width: 700px) and (min-height: 700px) {
    .lists {
      align-items: flex-start;
      padding-top: calc(50vh - var(--player-menu-above));
    }
  }
  @media (max-width: 599px) {
    .lists {
      flex-direction: column;
      justify-content: flex-start;
      gap: var(--player-menu-stack);
      overflow-y: auto;
      scrollbar-width: none;
      touch-action: pan-y;
    }
    section {
      flex: none;
      max-width: none;
      max-height: none;
    }
  }
</style>
