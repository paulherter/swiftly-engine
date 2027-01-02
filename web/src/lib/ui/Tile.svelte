<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import { hold } from '#lib/parts/hold';
  import { titleMenu } from '../title-menu';
  import { marks as changed } from '../state/marks.svelte';
  import { resolve } from '$app/paths';
  import type { Item } from '../api/types';
  import { progress } from '../format';
  import { placeMs, placeRunMs } from '../player/logic';
  import { hasPicture, tileHref, tilePicture, type SeriesRef } from '../home-rules';
  import Art from './Art.svelte';

  type Props = {
    item: Item;
    shape?: 'poster' | 'land';
    sub?: string;
    /** The series of an episode: its name, its pictures and the page the tile opens. */
    series?: SeriesRef;
    /** Weiterschauen starts playback at the resume point; every other tile opens its page. */
    from?: 'continue' | 'next' | 'other';
    /** the tick in the corner of a watched title */
    marks?: boolean;
    /** choosing several titles: a press picks this one instead of opening it */
    picking?: { on: boolean; toggle: () => void };
    /** starts choosing with this title */
    choose?: () => void;
  };
  let { item, shape = 'poster', sub = '', series, from = 'other', marks = true, picking, choose }: Props = $props();
  const ud = $derived(changed.of(item));
  const pct = $derived(progress(placeMs(ud), placeRunMs({ ...item, userData: ud })));
  // Player: an episode never has a backdrop of its own, so its series backdrop (landscape) or poster (portrait) shows.
  const art = $derived(
    item.kind === 'episode' && series
      ? { id: series.id, of: series, ...tilePicture(series.images, shape) }
      : { id: item.id, of: item, ...(item.kind === 'episode' ? { kind: 'primary' as const, whole: false } : tilePicture(item.images, shape)) }
  );
  // Player: a series and everything with a series is "tv", the rest "film".
  const symbol = $derived(item.kind === 'series' || item.kind === 'episode' ? ('tv' as const) : ('film' as const));
  const name = $derived(item.kind === 'episode' && series ? series.title : item.title);
  const href = $derived(tileHref(item, { play: (id) => resolve('/play/[id]', { id }), item: (id) => resolve('/item/[id]', { id }) }, series, from));
</script>

{#snippet inner()}
  <div class="pic s-c {shape}" class:whole={art.whole}>
    {#if art.whole}<span class="behind"><Art id={art.id} kind={art.kind} width={160} of={art.of} /></span>{/if}
    <Art has={hasPicture(art.of.images, art.kind)} id={art.id} kind={art.kind} width={shape === 'land' ? 480 : 320} of={art.of} symbol={symbol} color={art.whole || (item.kind === 'episode' && series) ? undefined : item.images?.[art.kind]?.color} />
    {#if picking}<span class="s-badge s-c pickb" class:on={picking.on}><Sign n={picking.on ? 'checkC' : 'circle'} /></span>{:else if marks && ud?.played}<span class="s-badge s-c"><Sign n="tick" /></span>{/if}
    {#if pct !== null}
      <div class="bar"><i style="transform: scaleX({pct / 100})"></i></div>
    {/if}
  </div>
  <div class="tt"><b>{name}</b><span>{sub || item.year || ''}</span></div>
{/snippet}

{#if picking}
  <button class="tile" type="button" aria-pressed={picking.on} onclick={picking.toggle}>{@render inner()}</button>
{:else}
  <a class="tile" {href} use:hold={(el) => titleMenu(el, item, name, from === 'other' ? undefined : from, choose)}>{@render inner()}</a>
{/if}

<style>
  button.tile {
    /* A button does not fill its place by itself; the room around a tile comes back on top (app.css .pgrid). */
    width: calc(100% + 2 * var(--p-5));
    text-align: start;
  }

  .pickb {
    --s: var(--p-18);

    padding: 0 var(--p-4);
  }

  .pickb.on {
    color: var(--color-accent-base);
  }
</style>
