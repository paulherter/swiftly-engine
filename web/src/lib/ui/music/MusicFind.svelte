<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte';
  import { replaceState } from '$app/navigation';
  import { page } from '$app/state';
  import { v1 } from '../../api/client';
  import type { MusicSearch, OutSearch, OutSong } from '../../api/music';
  import { count, queryParam } from '../../format';
  import { searchHref } from '../../nav.svelte';
  import { wishQueryOk } from '../../music-rules';
  import { t } from '../../i18n';
  import { notHereMusic } from '../../outside-music';
  import Btn from '../../parts/Btn.svelte';
  import Sign from '../../parts/Sign.svelte';
  import State from '../../parts/State.svelte';
  import { stands } from '../../state/ground.svelte';
  import { createLiveSearch, type SearchView } from '../../state/live-search';
  import type { Load } from '../../state/load';
  import { musicFlag } from '../../state/music.svelte';
  import { hearing } from '../../state/song-asks.svelte';
  import { search } from '../../state/search.svelte';
  import Rail from '../Rail.svelte';
  import StateView from '../StateView.svelte';
  import ArtistTile from './ArtistTile.svelte';
  import Charts from './Charts.svelte';
  import Genres from './Genres.svelte';
  import MusicTile from './MusicTile.svelte';
  import ReleaseTile from './ReleaseTile.svelte';
  import Songs from './Songs.svelte';

  // The search of the music half (app: WideSearchPage.swift): the charts and the genres until something is typed, then songs, artists, albums, playlists.
  // For who may ask for music what is not here follows below; the library never waits for it, and it failing leaves only that part away.
  type Hits = MusicSearch & { word: string; out: OutSearch; down: boolean };
  const nothing: OutSearch = { artists: [], albums: [] };
  let view = $state<SearchView<Hits>>({ kind: 'idle' });
  let genres = $state<string[]>([]);
  if (!search.text) search.text = queryParam(page.url, 'q');
  const q = $derived(search.text.trim());
  // Songs that are not here have a source of their own, the slowest one: nothing else waits for them, and they say nothing when they fail.
  // Kept by the word they were found for: what stands on the page is still about the last one until its own answer is there.
  let far = $state.raw<{ word: string; songs: OutSong[] }[]>([]);
  const FAR = 6;
  const farOf = (word: string) => far.find((f) => f.word === word)?.songs ?? [];
  function findFar(word: string, signal: AbortSignal) {
    const got = (songs: OutSong[]) => !signal.aborted && (far = [{ word, songs: songs.slice(0, FAR) }, ...far.filter((f) => f.word !== word)].slice(0, 2));
    if (!musicFlag.rights?.request || !wishQueryOk(word)) return void got([]);
    hearing(() => v1.outSongs(word, signal)).then((r) => got(r.items.filter((s) => !s.track)), () => got([]));
  }
  async function find(text: string, signal: AbortSignal, part: (d: Hits) => void): Promise<Hits> {
    if (!musicFlag.ready) await musicFlag.refresh();
    const away = musicFlag.rights?.request && wishQueryOk(text) ? v1.outMusicSearch(text, signal).catch(() => null) : nothing;
    findFar(text, signal);
    const own = await v1.musicSearch(text, signal, 12);
    part({ ...own, word: text, out: nothing, down: false });
    const out = await away;
    // The name of an artist finds the artist here but not every album of theirs, and those would come below as if they were missing.
    const theirs = out?.albums.length ? await Promise.all(own.artists.slice(0, 3).map((a) => v1.musicArtist(a.id).then((p) => p.albums, () => []))) : [];
    const more = out ? notHereMusic(out, { artists: own.artists, albums: [...own.albums, ...theirs.flat()] }) : nothing;
    return { ...own, word: text, out: { artists: more.artists.slice(0, 10), albums: more.albums.slice(0, 20) }, down: !out };
  }
  const here = (d: Hits) => d.tracks.length + d.artists.length + d.albums.length + (d.playlists?.length ?? 0);
  const outside = (d: Hits) => d.out.artists.length + d.out.albums.length;
  const live = createLiveSearch<Hits>({
    keep: 'music-search',
    run: find,
    isEmpty: (d) => !here(d) && !outside(d) && !d.down,
    onView: (v) => (view = v),
    onPause: (text) => replaceState(searchHref(true, text), page.state)
  });
  // Before the page is drawn: on the way back from a title the answer is part of the first picture, and the place on the page is found again.
  $effect.pre(() => {
    const word = q;
    untrack(() => live.input(word));
  });
  onDestroy(live.dispose);
  onMount(() => void v1.musicGenres().then((g) => (genres = g), () => {}));
  const shown = $derived(view.kind === 'results' ? view.data : view.kind === 'loading' ? view.previous : null);
  const farther = $derived(farOf(shown ? shown.word : q));
  const first = $derived(shown?.albums.find((a) => a.cover)?.cover ?? shown?.tracks.find((x) => x.cover)?.cover);
  stands(() => (first ? { kind: 'glow', cover: first } : { kind: 'plain' }));
  const other = (v: SearchView<Hits>): Exclude<Load<unknown>, { kind: 'ready' }> => (v.kind === 'idle' || v.kind === 'empty' || v.kind === 'results' ? { kind: 'empty' } : v);
  const opened = (e: MouseEvent) => void ((e.target as Element).closest('a, button') && search.remember());
  function clear() {
    search.text = '';
  }
</script>

<svelte:head><title>{t('Suche')} · Swiftly</title></svelte:head>

{#snippet more()}{#if farther.length}<section><div class="rail-head"><h2>{t('Songs')}</h2></div><Songs mixed={farther} numbered={false} /></section>{/if}{/snippet}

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
      {#if outside(shown) || farther.length}
        <div class="s-res" class:s-more={here(shown) > 0}><h2>{t('Nicht auf deinem Server')}</h2><small>{count(outside(shown) + farther.length)}</small></div>
        {#if shown.out.artists.length}<Rail title={t('Künstler')} shape="cover">{#each shown.out.artists as a (a.mbid)}<ArtistTile artist={a} asked={a.requested} />{/each}</Rail>{/if}
        {#if shown.out.albums.length}<Rail title={t('Alben')} shape="cover">{#each shown.out.albums as a (a.mbid)}<ReleaseTile release={a} asked={a.requested} named />{/each}</Rail>{/if}
        {@render more()}
      {:else if shown.down}<p class="s-hint">{here(shown) ? '' : t('Auf deinem Server gibt es dazu nichts.')} {t('Was nicht auf deinem Server ist, lässt sich gerade nicht suchen. Versuch es später noch mal.')}</p>{/if}
    </div>
  {:else}
    <StateView state={other(view)} retry={() => live.retry()}>
      {#snippet skeleton()}<div class="s-songs" aria-hidden="true">{#each Array(6) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}</div>{/snippet}
      {#snippet empty()}
        {#if view.kind === 'empty' && farther.length}
          <div class="s-found"><div class="s-res"><h2>{t('Nicht auf deinem Server')}</h2><small>{count(farther.length)}</small></div>{@render more()}</div>
        {:else if view.kind === 'empty'}
          <State n="search" title={t('Nichts gefunden')} text={t('Für „{word}“ gibt es hier nichts.', { word: q })}>
            {#snippet ways()}<Btn kind="side" compact onclick={clear}>{t('Suche leeren')}</Btn>{/snippet}
          </State>
        {:else if !q && (genres.length || musicFlag.rights?.request)}
          {#if musicFlag.rights?.request}<Charts />{/if}
          {#if genres.length}<section><div class="rail-head"><h2>{t('Genres')}</h2></div><Genres names={genres} /></section>{/if}
        {:else if !q}<State n="search" title={t('Songs, Alben und Künstler')} />{/if}
      {/snippet}
    </StateView>
  {/if}
</div>

<style>
  .s-hint {
    font-size: var(--p-15);
    line-height: var(--p-21);
    color: var(--color-text-secondary);
  }
</style>
