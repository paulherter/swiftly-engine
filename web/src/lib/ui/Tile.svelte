<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import { hold } from '#lib/parts/hold';
  import { titleMenu } from '../title-menu';
  import { marks as changed } from '../state/marks.svelte';
  import { resolve } from '$app/paths';
  import type { Item } from '../api/types';
  import { progress } from '../format';
  import { placeMs, placeRunMs } from '../player/logic';
  import { hasPicture, tileHref, type SeriesRef } from '../home-rules';
  import Art from './Art.svelte';

  type Props = {
    item: Item;
    shape?: 'poster' | 'land';
    sub?: string;
    /** The series of an episode: its name, its pictures and the page the tile opens. */
    series?: SeriesRef;
    /** Weiterschauen starts playback at the resume point; every other tile opens its page. */
    from?: 'continue' | 'other';
    /** the tick in the corner of a watched title */
    marks?: boolean;
  };
  let { item, shape = 'poster', sub = '', series, from = 'other', marks = true }: Props = $props();
  const ud = $derived(changed.of(item));
  const pct = $derived(progress(placeMs(ud), placeRunMs({ ...item, userData: ud })));
  // Player: an episode never has a backdrop of its own, so its series backdrop (landscape) or poster (portrait) shows.
  const art = $derived(
    item.kind === 'episode' && series
      ? { id: series.id, rev: series.rev, images: series.images, kind: shape === 'land' ? ('backdrop' as const) : ('primary' as const) }
      : { id: item.id, rev: item.rev, images: item.images, kind: shape === 'land' && item.kind !== 'episode' ? ('backdrop' as const) : ('primary' as const) }
  );
  // Player: a series and everything with a series is "tv", the rest "film".
  const symbol = $derived(item.kind === 'series' || item.kind === 'episode' ? ('tv' as const) : ('film' as const));
  const name = $derived(item.kind === 'episode' && series ? series.title : item.title);
  const href = $derived(tileHref(item, { play: (id) => resolve('/play/[id]', { id }), item: (id) => resolve('/item/[id]', { id }) }, series, from));
</script>

<a class="tile" {href} use:hold={(el) => titleMenu(el, item, name, from === 'continue')}>
  <div class="pic s-c {shape}">
    <Art has={hasPicture(art.images, art.kind)} id={art.id} kind={art.kind} width={shape === 'land' ? 480 : 320} rev={art.rev} symbol={symbol} color={item.kind === 'episode' && series ? undefined : item.images?.[art.kind]?.color} />
    {#if marks && ud?.played}<span class="s-badge s-c"><Sign n="tick" /></span>{/if}
    {#if pct !== null}
      <div class="bar"><i style="transform: scaleX({pct / 100})"></i></div>
    {/if}
  </div>
  <div class="tt"><b>{name}</b><span>{sub || item.year || ''}</span></div>
</a>
