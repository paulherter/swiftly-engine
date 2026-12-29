<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import { v1, imageUrl, stillUrl } from '#lib/api/client';
  import { everyPage } from '#lib/api/every-page';
  import { heroPicture } from '#lib/detail-rules';
  import type { Item } from '#lib/api/types';
  import { ordered } from '../logic';
  import FullMenu from './FullMenu.svelte';
  import Loader from './Loader.svelte';
  import MenuRow from './MenuRow.svelte';
  import { t } from '#lib/i18n';

  // "Folgen" and "Kapitel" (app: PlayerLayers.swift `sheetStrip`): one strip of stills from edge to edge, their tops on one line, the
  // running one larger with an accent ring. Under it one line on the running episode. The tabs and the season stand in the head.
  type ChapterTile = { id: string; label: string; detail?: string; on: boolean };
  let { item, positionMs, chapters, onclose, onchapter, onepisode }: { item: Item | null; /** where the running episode is now */ positionMs: number; chapters: ChapterTile[]; onclose: () => void; onchapter: (id: string) => void; onepisode: (id: string) => void } = $props();

  const wide = $derived(heroPicture(item?.images));
  const series = $derived(item?.kind === 'episode' && !!item.parentId);
  let tab = $state<'episodes' | 'chapters' | null>(null);
  const shown = $derived(tab ?? (series ? 'episodes' : 'chapters'));

  type Load = { kind: 'loading' } | { kind: 'failed' } | { kind: 'ready'; list: Item[] };
  let seasons = $state.raw<Item[]>([]);
  let season = $state('');
  let episodes = $state.raw<Load>({ kind: 'loading' });
  let choosing = $state(false);
  const seasonName = (s: Item | undefined) => s?.title || (s?.seasonNumber ? t('Staffel {n}', { n: s.seasonNumber }) : '');

  async function read(id: string) {
    season = id;
    choosing = false;
    episodes = { kind: 'loading' };
    try {
      const list = await everyPage((cursor) => v1.items({ parentId: id, limit: 500, cursor }));
      if (season === id) episodes = { kind: 'ready', list: ordered(list) };
    } catch {
      if (season === id) episodes = { kind: 'failed' };
    }
  }
  $effect(() => {
    const own = item?.parentId;
    if (!series || !own) return;
    void read(own);
    v1.item(own).then((s) => (s.parentId ? v1.items({ parentId: s.parentId, limit: 200 }) : null)).then((p) => p && (seasons = p.items.filter((i) => i.kind === 'season')), () => {});
  });

  /** What happens in the running episode, under the strip while its season is open. */
  const plot = $derived(episodes.kind === 'ready' ? episodes.list.find((e) => e.id === item?.id)?.overview : undefined);

  /** The strip opens with the running still in its middle. */
  function atRunning(el: HTMLElement) {
    const now = el.querySelector<HTMLElement>('.now');
    if (now) el.scrollLeft = now.offsetLeft - (el.clientWidth - now.offsetWidth) / 2;
  }
  /** Without a still the quiet ground stays, not the browser's broken picture. */
  const hide = (e: Event) => ((e.currentTarget as HTMLImageElement).hidden = true);
  const placeOf = (e: Item) => (e.id === item?.id ? positionMs : e.userData?.played ? 0 : (e.userData?.positionMs ?? 0));
  const minutes = (e: Item) => {
    const left = placeOf(e) > 0 && e.runtimeMs ? e.runtimeMs - placeOf(e) : 0;
    if (left > 0) return t('Noch {n} Min.', { n: Math.max(1, Math.round(left / 60_000)) });
    return e.runtimeMs ? t('{n} Min.', { n: Math.round(e.runtimeMs / 60_000) }) : '';
  };
</script>

{#snippet bar()}
  {#if series && chapters.length}
    <div class="tabs" role="tablist">
      <button role="tab" class:on={shown === 'episodes'} aria-selected={shown === 'episodes'} onclick={() => (tab = 'episodes')}>{t('Folgen')}</button>
      <button role="tab" class:on={shown === 'chapters'} aria-selected={shown === 'chapters'} onclick={() => (tab = 'chapters')}>{t('Kapitel')}</button>
    </div>
  {:else}
    <h2>{shown === 'episodes' ? t('Folgen') : t('Kapitel')}</h2>
  {/if}
  {#if shown === 'episodes' && seasons.length > 1}
    <button class="drop" aria-expanded={choosing} onclick={() => (choosing = !choosing)}>{seasonName(seasons.find((s) => s.id === season))}<Sign n="down" class="icon" /></button>
  {/if}
{/snippet}

<FullMenu title={shown === 'episodes' ? t('Folgen') : t('Kapitel')} {onclose} {bar}>
  {#if shown === 'chapters'}
    <div class="band"><div class="strip" {@attach atRunning} data-scrolls>
      {#each chapters as c (c.id)}
        <button class="stop" class:now={c.on} aria-current={c.on || undefined} onclick={() => onchapter(c.id)}>
          <span class="still">
            {#if item && wide}<img src={imageUrl(item.id, wide, 600, item.rev)} alt="" loading="lazy" onerror={hide} />{/if}
            {#if c.on}<span class="running"><Sign n="play" class="icon" />{t('Läuft')}</span>{/if}
          </span>
          <span class="called">{c.label}</span>
          <span class="facts num">{c.detail}</span>
        </button>
      {/each}
    </div></div>
  {:else if choosing}
    <div class="seasons" role="menu" data-scrolls>
      {#each seasons as s (s.id)}<MenuRow label={seasonName(s)} on={s.id === season} onclick={() => read(s.id)} />{/each}
    </div>
  {:else if episodes.kind === 'loading'}
    <div class="wait" aria-busy="true"><Loader /></div>
  {:else if episodes.kind === 'failed'}
    <div class="wait"><button class="drop" onclick={() => read(season)}>{t('Nochmal versuchen')}</button></div>
  {:else}
    <div class="band"><div class="strip" {@attach atRunning} data-scrolls>
      {#each episodes.list as e (e.id)}
        {@const now = e.id === item?.id}
        {@const share = e.runtimeMs ? Math.min(1, placeOf(e) / e.runtimeMs) : 0}
        <button class="stop" class:now class:done={!now && e.userData?.played} aria-current={now || undefined} onclick={() => (now ? onclose() : onepisode(e.id))}>
          <span class="still">
            {#if stillUrl(e)}<img src={stillUrl(e)} alt="" loading="lazy" onerror={hide} />{/if}
            {#if now}<span class="running"><Sign n="play" class="icon" />{t('Läuft')}</span>{/if}
            {#if e.userData?.played && !now}<span class="seen" title={t('Gesehen')}><Sign n="tick" class="icon" /></span>{/if}
            {#if share > 0}<span class="gauge"><i style="transform: scaleX({share})"></i></span>{/if}
          </span>
          <span class="called">{e.episodeNumber ? `${e.episodeNumber}. ` : ''}{e.title}</span>
          <span class="facts num">{minutes(e)}</span>
        </button>
      {/each}
    </div>
    {#if plot}<p class="plot">{plot}</p>{/if}</div>
  {/if}
</FullMenu>

<style>
  h2 {
    margin: 0;
    font-size: var(--player-menu-title);
    font-weight: 600;
  }
  .tabs,
  .drop {
    display: flex;
    flex: none;
    align-items: center;
    height: var(--player-segment);
    border-radius: var(--radius-pill);
    background: var(--player-fill-quiet);
    font-size: var(--player-segment-type);
    font-weight: 600;
  }
  .tabs {
    padding: var(--space-hair);
  }
  .tabs button {
    height: 100%;
    padding: 0 var(--space-3);
    border-radius: var(--radius-pill);
    color: var(--player-text-segment);
    transition: background-color var(--motion-select);
  }
  .tabs .on {
    background: var(--player-fill-selected);
    color: var(--color-text-on-glass);
  }
  .drop {
    gap: var(--space-1);
    padding: 0 var(--space-nudge) 0 var(--space-3);
  }
  .drop :global(.icon) {
    width: var(--icon-size-chip);
    height: var(--icon-size-chip);
  }
  .band {
    --w: min(var(--player-tile-width), 62vw, (100dvh - 250px) * 1.5);
    display: flex;
    flex: 1;
    flex-direction: column;
    justify-content: center;
    min-height: 0;
  }
  .strip {
    display: flex;
    flex: none;
    align-items: flex-start;
    gap: var(--player-strip-gap);
    margin: 0 calc(-1 * var(--player-side));
    padding: 0 var(--player-side);
    overflow-x: auto;
    overscroll-behavior: contain;
    scrollbar-width: none;
    touch-action: pan-x;
  }
  .stop {
    display: flex;
    flex: none;
    flex-direction: column;
    width: var(--w);
    transition: transform var(--motion-press);
  }
  .stop:active {
    transform: scale(0.97);
  }
  .now {
    width: calc(var(--w) * 1.16);
  }
  .still {
    position: relative;
    aspect-ratio: 16 / 9;
    margin-bottom: var(--space-2);
    border-radius: var(--radius-wide-phone);
    background: var(--player-tile-ground);
    overflow: hidden;
  }
  .still img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .now .still::after {
    content: '';
    position: absolute;
    inset: 0;
    border: var(--player-tile-ring) solid var(--color-accent-base);
    border-radius: inherit;
  }
  .running {
    position: absolute;
    top: var(--player-tile-inset);
    left: var(--player-tile-inset);
    display: flex;
    align-items: center;
    height: var(--player-tile-now);
    border-radius: var(--radius-pill);
    background: var(--color-accent-base);
    color: var(--player-ink);
    gap: var(--space-1);
    padding: 0 var(--space-2);
    font-size: var(--player-tile-now-type);
    font-weight: 700;
  }
  .running :global(.icon) {
    width: var(--icon-size-badge);
    height: var(--icon-size-badge);
  }
  /* A mark is information, not a choice: white on the dark plate of every tile. */
  .seen {
    position: absolute;
    top: var(--space-snug);
    right: var(--space-snug);
    display: grid;
    place-items: center;
    height: var(--player-tile-badge);
    padding: 0 var(--space-snug);
    border-radius: var(--radius-badge);
    background: var(--color-overlay-badge);
  }
  .seen :global(.icon) {
    width: var(--player-menu-mark);
    height: var(--player-menu-mark);
  }
  .still:has(.gauge)::before {
    content: '';
    position: absolute;
    inset: auto 0 0;
    height: var(--player-tile-shade);
    background: linear-gradient(transparent, var(--color-overlay-tile-shade));
  }
  .gauge {
    position: absolute;
    inset: auto 0 0;
    height: var(--player-track);
    background: var(--color-overlay-track);
  }
  .gauge i {
    display: block;
    height: 100%;
    background: var(--color-accent-base);
    transform-origin: left center;
  }
  .called,
  .facts {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--player-segment-type);
    line-height: var(--space-4);
  }
  .done .called {
    color: var(--color-text-secondary);
  }
  .facts {
    margin-top: var(--space-hair);
    color: var(--color-text-tertiary);
  }
  .plot {
    display: -webkit-box;
    max-width: var(--player-tile-text);
    margin: var(--space-5) 0 0;
    overflow: hidden;
    font-size: var(--player-menu-type);
    line-height: var(--space-5);
    font-weight: 500;
    color: var(--player-text-dim);
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
  }
  .wait {
    display: grid;
    flex: 1;
    place-items: center;
  }
  .seasons {
    width: min(var(--player-menu-page), 100%);
    margin: auto;
    overflow-y: auto;
    touch-action: pan-y;
  }
  .stop:focus-visible,
  .tabs button:focus-visible,
  .drop:focus-visible {
    outline: 2px solid var(--color-accent-base);
    outline-offset: 2px;
  }
  @media (prefers-reduced-motion: reduce) {
    .stop:active {
      transform: none;
    }
  }
</style>
