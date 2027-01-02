<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { resolve } from '$app/paths';
  import { v1 } from '#lib/api/client';
  import type { TrackRow } from '#lib/api/music';
  import { t } from '#lib/i18n';
  import { songCount, type LibKind, type LibRow } from '#lib/music-library-rules';
  import Chip from '#lib/parts/Chip.svelte';
  import { openMenu } from '#lib/parts/menu';
  import Sign from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { listens, pageLibrary as lib } from '#lib/state/music-library.svelte';
  import { Pager } from '#lib/state/pager.svelte';
  import SelectButton from '#lib/ui/SelectButton.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import { albumTracks, anyTracks, artistTracks, fetchAndPlay, playlistTracks } from '#lib/ui/music/actions';
  import MusicEmpty from '#lib/ui/music/MusicEmpty.svelte';
  import MusicTile from '#lib/ui/music/MusicTile.svelte';
  import { addPlaylist } from '#lib/ui/music/new-playlist';
  import PagedSongs from '#lib/ui/music/PagedSongs.svelte';

  // The whole library as tiles, the songs as rows (app: WideLibraryPage.swift). Its filter and order are its own, not the side bar's.
  onDestroy(listens(lib));
  let tracks = $state(new Pager<TrackRow>(async () => ({ items: [], total: 0, sort: '', sorts: [] })));
  function loadSongs() {
    const sort = lib.songSort;
    tracks = new Pager<TrackRow>((cursor) => v1.musicTracks({ sort, cursor, limit: 100 }), `songs:${sort}`);
    void tracks.load();
  }
  if (lib.songs) loadSongs();
  onMount(() => void lib.load());
  const kinds: [LibKind, string][] = [['playlist', t('Playlists')], ['album', t('Alben')], ['artist', t('Künstler|Viele')]];
  const order = [{ id: 'newest', label: t('Zuletzt hinzugefügt') }, { id: 'alpha', label: t('Name') }];
  const first = $derived(lib.rows.find((r) => r.cover)?.cover);
  stands(() => (lib.view === 'loading' ? undefined : first ? { kind: 'glow', cover: first } : { kind: 'plain' }));
  const way = (r: LibRow) =>
    r.kind === 'playlist' ? { href: resolve('/music/playlist/[id]', { id: r.id }), get: playlistTracks } : r.kind === 'album' ? { href: resolve('/music/album/[id]', { id: r.id }), get: albumTracks } : { href: resolve('/music/artist/[id]', { id: r.id }), get: artistTracks };
  let end: HTMLElement | undefined = $state();
  $effect(() => {
    void lib.rows.length;
    if (!end) return;
    const io = new IntersectionObserver((es) => es.some((e) => e.isIntersecting) && lib.loadMore(), { rootMargin: '900px' });
    io.observe(end);
    return () => io.disconnect();
  });
</script>

<svelte:head><title>{t('Bibliothek')} · Swiftly</title></svelte:head>

<div class="content s-page s-listpage">
  <h1 data-name>{t('Bibliothek')}</h1>
  {#if lib.bare}<MusicEmpty />
  {:else}
    <div class="s-tools">
      {#each kinds as [k, name] (k)}<Chip on={!lib.songs && lib.filter === k} onclick={() => ((lib.songs = false), lib.pick(k))}>{name}</Chip>{/each}
      <Chip on={lib.songs} onclick={() => ((lib.songs = !lib.songs), lib.songs && loadSongs())}>{t('Songs')}</Chip>
      <span></span>
      {#if lib.songs}{#if tracks.sorts.length > 1}<SelectButton label={t('Sortieren')} n="sort" value={tracks.sorts.find((s) => s.id === lib.songSort)?.label ?? ''} entries={tracks.sorts} selected={lib.songSort} onselect={(id) => ((lib.songSort = id), loadSongs())} />{/if}
      {:else}<SelectButton label={t('Sortieren')} n="sort" value={lib.order === 'newest' ? t('Zuletzt') : t('Name')} entries={order} selected={lib.order} onselect={(id) => lib.sortBy(id === 'alpha' ? 'alpha' : 'newest')} />{/if}
      <button type="button" class="s-glass s-round s-low" aria-label={t('Neue Playlist')} aria-haspopup="menu" aria-expanded="false" onclick={(e) => addPlaylist(e.currentTarget)}><Sign n="plus" s={18} /></button>
      <button type="button" class="s-glass s-round s-low" aria-label={t('Zufall')} onclick={() => void fetchAndPlay(anyTracks(), '', true)}><Sign n="shuffle" s={18} /></button>
    </div>
    {#if lib.songs}
      {#if tracks.view.kind === 'ready'}<PagedSongs list={tracks} />{:else}<StateView state={tracks.view} retry={() => void tracks.load()} />{/if}
    {:else if lib.view !== 'ready'}
      <StateView state={lib.view === 'loading' ? { kind: 'loading' } : { kind: 'error', message: '' }} retry={() => void lib.load()}>
        {#snippet skeleton()}<div class="s-tiles">{#each Array(12) as _, i (i)}<div class="s-tile" aria-hidden="true"><span class="s-art s-sk s-c"></span><span class="s-sk s-c s-bar"></span></div>{/each}</div>{/snippet}
      </StateView>
    {:else}
      <div class="s-tiles">
        {#if !lib.filter || lib.filter === 'playlist'}<MusicTile heart name={t('Lieblingssongs')} sub={songCount(lib.liked)} href={resolve('/music/liked')} />{/if}
        {#each lib.rows as r (r.kind + r.id)}{@const w = way(r)}<MusicTile href={w.href} cover={r.cover} name={r.name} sub={r.line} round={r.kind === 'artist'} of={`${r.kind}:${r.id}`} onplay={() => void fetchAndPlay(w.get(r.id), `${r.kind}:${r.id}`)} />{/each}
      </div>
      {#if lib.filter && !lib.rows.length}<State n="music" title={lib.filter === 'playlist' ? t('Noch keine Playlist') : t('Hier ist noch nichts')} />{/if}
      <div bind:this={end}></div>
      {#if lib.stuck}<button type="button" class="s-again" onclick={() => lib.loadMore()}>{t('Mehr laden')}</button>{/if}
    {/if}
  {/if}
</div>
