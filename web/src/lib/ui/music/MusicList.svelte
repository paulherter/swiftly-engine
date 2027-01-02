<script module lang="ts">
  /** The order somebody picked stays while the page is open, also on the way back from an album. */
  const picked: Record<string, string> = {};
</script>

<script lang="ts">
  import { untrack } from 'svelte';
  import { goto } from '$app/navigation';
  import { page } from '$app/state';
  import { v1 } from '#lib/api/client';
  import type { AlbumCard, ArtistCard } from '#lib/api/music';
  import { queryParam } from '#lib/format';
  import { t } from '#lib/i18n';
  import { genreRadioShown } from '#lib/music-radio';
  import Chip from '#lib/parts/Chip.svelte';
  import State from '#lib/parts/State.svelte';
  import { toast } from '#lib/parts/toast';
  import { frame } from '#lib/state/frame.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { music } from '#lib/state/music-player.svelte';
  import { LongList } from '#lib/state/long-list.svelte';
  import { Pager } from '#lib/state/pager.svelte';
  import SelectButton from '#lib/ui/SelectButton.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import MusicEmpty from './MusicEmpty.svelte';
  import MusicTile from './MusicTile.svelte';

  // Every album or every artist as tiles, in the server's orders; `genre` narrows the albums to one.
  let { mode }: { mode: 'artists' | 'albums' } = $props();
  type Card = { album?: AlbumCard; artist?: ArtistCard; id: string };
  const genre = $derived(mode === 'albums' ? queryParam(page.url, 'genre') : '');
  let sort = $state(queryParam(page.url, 'sort') || untrack(() => picked[mode]) || '');
  function order(id: string) {
    sort = picked[mode] = id;
    // An address that names an order would bring that one back on the way back from an album.
    if (!queryParam(page.url, 'sort')) return;
    const [path, query] = page.url.hash.split('?');
    const q = new URLSearchParams(query);
    q.set('sort', id);
    // A shallow change would not do: the way back opens the address the page was opened with.
    void goto(`${path}?${q}`, { replace: true, reset: false });
  }
  let list = $state(new Pager<Card>(async () => ({ items: [], total: 0, sort: '', sorts: [] })));
  $effect(() => {
    const q = { sort: sort || undefined, genre: genre || undefined, limit: 60 };
    const next = new Pager<Card>(async (cursor) => {
      if (mode === 'artists') {
        const p = await v1.musicArtists({ ...q, cursor });
        return { ...p, items: p.items.map((artist) => ({ artist, id: artist.id })) };
      }
      const p = await v1.musicAlbums({ ...q, cursor });
      return { ...p, items: p.items.map((album) => ({ album, id: album.id })) };
    }, `${mode}:${genre}:${sort}`);
    list = next;
    void next.load();
  });
  const title = $derived(genre || (mode === 'artists' ? t('Künstler|Viele') : t('Alben')));
  $effect(() => void (frame.title = title));
  const first = $derived(list.items.map((c) => c.album?.cover ?? c.artist?.cover).find(Boolean));
  stands(() => (list.view.kind === 'loading' ? undefined : first ? { kind: 'glow', cover: first } : { kind: 'plain' }));
  const long = new LongList(() => list.items.length, '.s-tile');
  let end: HTMLElement | undefined = $state();
  $effect(() => {
    void list.items.length;
    if (!end) return;
    const io = new IntersectionObserver((es) => es.some((e) => e.isIntersecting) && void list.loadMore(), { rootMargin: '900px' });
    io.observe(end);
    return () => io.disconnect();
  });
  const radio = () =>
    void music.startGenreRadio(genre).then(
      (ok) => { if (!ok) void toast(t('Dazu findet Swiftly noch nichts Passendes.'), 'info'); },
      () => void toast(t('Das hat nicht geklappt'), 'warn')
    );
</script>

<svelte:head><title>{title} · Swiftly</title></svelte:head>

<div class="content s-page s-listpage">
  <h1 data-name>{title}</h1>
  {#if list.view.kind === 'ready'}
    <div class="s-tools">
      {#if list.sorts.length > 1}<SelectButton label={t('Sortieren')} value={list.sorts.find((s) => s.id === list.sort)?.label ?? ''} n="sort" entries={list.sorts} selected={list.sort} onselect={order} />{/if}
      {#if genreRadioShown(genre, list.total)}<Chip n="sparkle" onclick={radio}>{t('Mix starten')}</Chip>{/if}
    </div>
    <div class="s-tiles s-long" bind:this={long.el} style:min-height="{long.height}px" style:padding-top="{long.part.before}px" style:padding-bottom="{long.part.after}px" onfocusin={long.onfocus} onfocusout={long.onfocus} role="presentation">
      {#each long.places as i (i === null ? '' : list.items[i].id)}{#if i === null}<div style:height="{long.part.between}px" style:grid-column="1 / -1" role="presentation"></div>{:else}<MusicTile album={list.items[i].album} artist={list.items[i].artist} />{/if}{/each}
    </div>
    <div bind:this={end}></div>
    {#if list.tail === 'failed'}<button type="button" class="s-again" onclick={() => void list.loadMore()}>{t('Mehr laden')}</button>{/if}
  {:else}
    <StateView state={list.view} retry={() => void list.load()}>
      {#snippet skeleton()}<div class="s-tiles" aria-hidden="true">{#each Array(12) as _, i (i)}<div class="s-tile"><span class="s-art s-sk s-c"></span><span class="s-sk s-c s-bar"></span></div>{/each}</div>{/snippet}
      {#snippet empty()}{#if genre}<State n="music" title={t('Nichts gefunden')} text={t('In diesem Genre liegt noch nichts.')} />{:else}<MusicEmpty />{/if}{/snippet}
    </StateView>
  {/if}
</div>
