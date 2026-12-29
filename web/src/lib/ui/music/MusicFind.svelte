<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { replaceState } from '$app/navigation';
  import { page } from '$app/state';
  import { resolve } from '$app/paths';
  import { v1 } from '../../api/client';
  import type { MusicSearch } from '../../api/music';
  import { queryParam } from '../../format';
  import { t } from '../../i18n';
  import Btn from '../../parts/Btn.svelte';
  import Sign from '../../parts/Sign.svelte';
  import State from '../../parts/State.svelte';
  import { stands } from '../../state/ground.svelte';
  import { createLiveSearch, type SearchView } from '../../state/live-search';
  import type { Load } from '../../state/load';
  import { search } from '../../state/search.svelte';
  import Rail from '../Rail.svelte';
  import StateView from '../StateView.svelte';
  import Genres from './Genres.svelte';
  import MusicTile from './MusicTile.svelte';
  import Songs from './Songs.svelte';

  // The search of the music half (app: WideSearchPage.swift): the genres until something is typed, then songs, artists, albums, playlists.
  let view = $state<SearchView<MusicSearch>>({ kind: 'idle' });
  let genres = $state<string[]>([]);
  if (!search.text) search.text = queryParam(page.url, 'q');
  const q = $derived(search.text.trim());
  const live = createLiveSearch<MusicSearch>({
    run: (text, signal) => v1.musicSearch(text, signal, 12),
    isEmpty: (d) => !d.tracks.length && !d.artists.length && !d.albums.length && !d.playlists?.length,
    onView: (v) => (view = v),
    onPause: (text) => replaceState(`${resolve('/search')}?q=${encodeURIComponent(text)}`, page.state)
  });
  $effect(() => live.input(q));
  onDestroy(live.dispose);
  onMount(() => void v1.musicGenres().then((g) => (genres = g), () => {}));
  const shown = $derived(view.kind === 'results' ? view.data : view.kind === 'loading' ? view.previous : null);
  const first = $derived(shown?.albums.find((a) => a.cover)?.cover ?? shown?.tracks.find((x) => x.cover)?.cover);
  stands(() => (first ? { kind: 'glow', cover: first } : { kind: 'plain' }));
  const other = (v: SearchView<MusicSearch>): Exclude<Load<unknown>, { kind: 'ready' }> => (v.kind === 'idle' || v.kind === 'empty' || v.kind === 'results' ? { kind: 'empty' } : v);
  const opened = (e: MouseEvent) => void ((e.target as Element).closest('a, button') && search.remember());
  function clear() {
    search.text = '';
  }
</script>

<svelte:head><title>{t('Suche')} · Swiftly</title></svelte:head>

<div class="content s-page s-listpage">
  <form class="s-infield" role="search" onsubmit={(e) => (e.preventDefault(), search.remember())}>
    <label class="s-search s-glass">
      <Sign n="mag" />
      <input type="search" bind:value={search.text} placeholder={t('Songs, Alben und Künstler')} aria-label={t('Suchen')} enterkeyhint="search" autocomplete="off" />
      <button type="button" aria-label={t('Suche leeren')} onclick={clear}><Sign n="clear" /></button>
    </label>
  </form>
  {#if shown}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="s-found" class:s-stale={view.kind === 'loading'} aria-busy={view.kind === 'loading'} onclick={opened}>
      {#if shown.tracks.length}<section><div class="rail-head"><h2>{t('Songs')}</h2></div><Songs tracks={shown.tracks.slice(0, 6)} numbered={false} /></section>{/if}
      {#if shown.artists.length}<Rail title={t('Künstler')} shape="cover">{#each shown.artists as a (a.id)}<MusicTile artist={a} />{/each}</Rail>{/if}
      {#if shown.albums.length}<Rail title={t('Alben')} shape="cover">{#each shown.albums as a (a.id)}<MusicTile album={a} />{/each}</Rail>{/if}
      {#if shown.playlists?.length}<Rail title={t('Playlists')} shape="cover">{#each shown.playlists as p (p.id)}<MusicTile playlist={p} />{/each}</Rail>{/if}
    </div>
  {:else}
    <StateView state={other(view)} retry={() => live.retry()}>
      {#snippet skeleton()}<div class="s-songs" aria-hidden="true">{#each Array(6) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}</div>{/snippet}
      {#snippet empty()}
        {#if view.kind === 'empty'}
          <State n="search" title={t('Nichts gefunden')} text={t('Für „{word}“ gibt es hier nichts.', { word: q })}>
            {#snippet ways()}<Btn kind="side" compact onclick={clear}>{t('Suche leeren')}</Btn>{/snippet}
          </State>
        {:else if !q && genres.length}
          <section><div class="rail-head"><h2>{t('Genres')}</h2></div><Genres names={genres} /></section>
        {:else if !q}<State n="search" title={t('Songs, Alben und Künstler')} />{/if}
      {/snippet}
    </StateView>
  {/if}
</div>
