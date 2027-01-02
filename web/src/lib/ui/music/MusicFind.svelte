<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte';
  import { replaceState } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { page } from '$app/state';
  import { engineUrl, v1 } from '../../api/client';
  import type { MusicSearch, OutSearch, OutSong } from '../../api/music';
  import { count, queryParam } from '../../format';
  import { searchHref } from '../../nav.svelte';
  import { releaseType, trackArtist, wishQueryOk } from '../../music-rules';
  import { t } from '../../i18n';
  import { behind, bestOf, related, type Best } from '../../music-best';
  import { notHereMusic, outAlbum, outArtist, personHref } from '../../outside-music';
  import Btn from '../../parts/Btn.svelte';
  import Sign from '../../parts/Sign.svelte';
  import State from '../../parts/State.svelte';
  import { stands } from '../../state/ground.svelte';
  import { askFar, type Far } from '../../state/far-songs';
  import { createLiveSearch, type SearchView } from '../../state/live-search';
  import type { Load } from '../../state/load';
  import { music } from '../../state/music-player.svelte';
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
  import Way from './Way.svelte';

  // The search of the music half (app: WideSearchPage.swift): the charts and the genres until something is typed, then songs, artists, albums, playlists.
  // For who may ask for music what is not here follows below; the library never waits for it, and it failing leaves only that part away.
  type Hits = MusicSearch & { word: string; out: OutSearch; down: boolean };
  const nothing: OutSearch = { artists: [], albums: [] };
  let view = $state<SearchView<Hits>>({ kind: 'idle' });
  let genres = $state<string[]>([]);
  if (!search.text) search.text = queryParam(page.url, 'q');
  const q = $derived(search.text.trim());
  // Songs that are not here have a source of their own: nothing else waits for them.
  // Kept by the word they were found for: what stands on the page is still about the last one until its own answer is there.
  let far = $state.raw<(Far & { word: string })[]>([]);
  const FAR = 6;
  const farOf = (word: string) => far.find((f) => f.word === word)?.songs ?? [];
  const COMING: Far = { songs: [], is: 'coming' };
  let list = $state<HTMLElement>();
  /** What came while a pointer was on the songs: the row somebody is about to press stays where it is until they are gone. */
  let later: (() => void) | undefined;
  const swap = () => {
    later?.();
    later = undefined;
  };
  function findFar(word: string, signal: AbortSignal) {
    const got = (f: Far) => {
      if (signal.aborted) return;
      later = () => void (far = [{ word, is: f.is, songs: f.songs.filter((s) => !s.track).slice(0, FAR) }, ...far.filter((x) => x.word !== word)].slice(0, 2));
      if (!(far.find((x) => x.word === word)?.songs.length && list?.matches(':hover, :focus-within'))) swap();
    };
    if (!musicFlag.rights?.request || !wishQueryOk(word)) return got({ songs: [], is: 'there' });
    void askFar((parts) => hearing(() => v1.outSongs(word, signal, parts)), signal, got);
  }
  /** Between two tries of a source that does not answer. */
  const AGAIN_MS = [3000, 8000, 20_000, 40_000];
  /** Outside somebody else pays for every letter: only a word that stands for a moment is asked for there. */
  const REST_MS = 200;
  async function find(text: string, signal: AbortSignal, part: (d: Hits) => void): Promise<Hits> {
    if (!musicFlag.ready) await musicFlag.refresh();
    const asks = !!musicFlag.rights?.request && wishQueryOk(text);
    const rest = new Promise<void>((done) => setTimeout(done, REST_MS));
    void rest.then(() => !signal.aborted && findFar(text, signal));
    const away = asks ? rest.then(() => (signal.aborted ? null : v1.outMusicSearch(text, signal, true))).catch(() => null) : Promise.resolve(nothing);
    const own = await v1.musicSearch(text, signal, 12);
    part({ ...own, word: text, out: nothing, down: false });
    // The name of an artist finds the artist here but not every album of theirs, and those would come below as if they were missing.
    const theirs = asks ? Promise.all(own.artists.slice(0, 3).map((a) => v1.musicArtist(a.id).then((p) => p.albums, () => []))) : Promise.resolve([]);
    let shown = nothing;
    const show = async (out: OutSearch | null): Promise<Hits> => {
      if (out) {
        const more = notHereMusic(out, { artists: own.artists, albums: [...own.albums, ...(await theirs).flat()] });
        shown = { artists: behind(shown.artists, more.artists).slice(0, 10), albums: behind(shown.albums, more.albums).slice(0, 20) };
      }
      return { ...own, word: text, out: shown, down: !out };
    };
    const first = await away;
    if (first && !first.partial) return show(first);
    part(await show(first));
    // The slower source: this answer waits for it. Without it what stands there stays, and it is asked again.
    for (const ms of [0, ...AGAIN_MS]) {
      // Without anything to show yet the next try has to wait, too.
      if (ms || !first) await new Promise<void>((done) => setTimeout(done, ms || 1500));
      if (signal.aborted) break;
      const all = await v1.outMusicSearch(text, signal).catch(() => null);
      if (all) return show(all);
      part({ ...(await show(first)), down: true });
    }
    return { ...(await show(first)), down: true };
  }
  const here = (d: Hits) => d.tracks.length + d.artists.length + d.albums.length + (d.playlists?.length ?? 0);
  const outside = (d: Hits) => d.out.artists.length + d.out.albums.length;
  const live = createLiveSearch<Hits>({
    keep: 'music-search',
    delay: 90,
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
  const ready = $derived(view.kind === 'results' ? view.data : view.kind === 'loading' ? view.previous : null);
  /** Nothing of the word is here, but its songs from outside are: they do not wait for the artists and albums. */
  const all = $derived(ready?.word !== q && farOf(q).length ? { tracks: [], artists: [], albums: [], word: q, out: nothing, down: false } satisfies Hits : ready);
  const songs = $derived<Far>(far.find((f) => f.word === (all ? all.word : q)) ?? (musicFlag.rights?.request ? COMING : { songs: [], is: 'there' }));
  const farther = $derived(songs.songs);
  const shown = $derived(all && { ...all, out: { ...all.out, artists: related(all.word, all.out.artists, songs.is === 'coming' ? null : farther) } });
  /** What stood on top for a word stays there: a later answer pushes nothing down. */
  let top: { word: string; best: Best | null } | undefined;
  const best = $derived.by(() => {
    if (!shown) return null;
    const now = bestOf(shown.word, shown, shown.out, songs.is === 'there' ? farther : null);
    const was = top?.word === shown.word ? top.best : null;
    const best = was && !was.here && !now?.here ? was : now;
    top = { word: shown.word, best };
    return best;
  });
  const first = $derived(shown?.albums.find((a) => a.cover)?.cover ?? shown?.tracks.find((x) => x.cover)?.cover);
  stands(() => (first ? { kind: 'glow', cover: first } : { kind: 'plain' }));
  const other = (v: SearchView<Hits>): Exclude<Load<unknown>, { kind: 'ready' }> => (v.kind === 'idle' || v.kind === 'empty' || v.kind === 'results' ? { kind: 'empty' } : v);
  const opened = (e: MouseEvent) => void ((e.target as Element).closest('a, button') && search.remember());
  function clear() {
    search.text = '';
  }
</script>

<svelte:head><title>{t('Suche')} · Swiftly</title></svelte:head>

{#snippet bones()}<div class="s-songs" aria-hidden="true">{#each Array(FAR) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}</div>{/snippet}
{#snippet more()}{#if farther.length || songs.is === 'coming'}<section bind:this={list} onpointerleave={swap} onfocusout={swap}><div class="rail-head"><h2>{t('Songs')}</h2></div>{#if farther.length}<Songs mixed={farther} numbered={false} />{:else}{@render bones()}{/if}</section>{/if}{/snippet}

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
    <div class="s-found" class:s-stale={view.kind === 'loading' && all === ready} aria-busy={view.kind === 'loading'} onclick={opened}>
      {#if best}
        {@const artist = best.kind === 'artist' ? (best.here ? shown.artists.find((x) => x.id === best.id) : undefined) : undefined}
        {@const album = best.kind === 'album' && best.here ? shown.albums.find((x) => x.id === best.id) : undefined}
        {@const track = best.kind === 'track' ? shown.tracks.find((x) => x.id === best.id) : undefined}
        {@const outArtistHit = best.here || best.kind !== 'artist' ? undefined : (shown.out.artists.find((x) => x.mbid === best.id) ?? (best.name ? { mbid: best.id, name: best.name } : undefined))}
        {@const outAlbumHit = best.here ? undefined : shown.out.albums.find((x) => x.mbid === best.id)}
        <section class="best">
          <div class="rail-head"><h2>{t('Bester Treffer')}</h2></div>
          {#if artist}<Way href={personHref({ id: artist.id, name: artist.name })} cover={artist.cover} round name={artist.name} sub={t('Künstler')} />
          {:else if album}<Way href={resolve('/music/album/[id]', { id: album.id })} cover={album.cover} name={album.title} sub={[t('Album'), album.artist?.name].filter(Boolean).join(' · ')} />
          {:else if track}<Way onclick={() => (track.id === music.now?.id ? void music.toggle() : music.playTracks([track]))} cover={track.cover} name={track.title} sub={[t('Song'), trackArtist(track)].filter(Boolean).join(' · ')} />
          {:else if outArtistHit}<Way href={outArtist({ mbid: outArtistHit.mbid, name: outArtistHit.name, url: `/swiftly/v1/music/artist-picture/${outArtistHit.mbid}` })} url={engineUrl(`/swiftly/v1/music/artist-picture/${outArtistHit.mbid}`)} round name={outArtistHit.name} sub={t('Künstler')} />
          {:else if outAlbumHit}<Way href={outAlbum({ mbid: outAlbumHit.mbid, name: outAlbumHit.title, artist: outAlbumHit.artist, artistMbid: outAlbumHit.artistMbid, type: outAlbumHit.primaryType, url: outAlbumHit.coverUrl })} url={engineUrl(outAlbumHit.coverUrl)} name={outAlbumHit.title} sub={[releaseType(outAlbumHit.primaryType), outAlbumHit.artist].filter(Boolean).join(' · ')} />{/if}
        </section>
      {/if}
      {#if shown.tracks.length}<section><div class="rail-head"><h2>{t('Songs')}</h2></div><Songs tracks={shown.tracks.slice(0, 6)} numbered={false} /></section>{/if}
      {#if shown.artists.length}<Rail title={t('Künstler|Viele')} shape="cover">{#each shown.artists as a (a.id)}<MusicTile artist={a} />{/each}</Rail>{/if}
      {#if shown.albums.length}<Rail title={t('Alben')} shape="cover">{#each shown.albums as a (a.id)}<MusicTile album={a} />{/each}</Rail>{/if}
      {#if shown.playlists?.length}<Rail title={t('Playlists')} shape="cover">{#each shown.playlists as p (p.id)}<MusicTile playlist={p} />{/each}</Rail>{/if}
      {#if outside(shown) || farther.length}
        <div class="s-res" class:s-more={here(shown) > 0}><h2>{t('Nicht auf deinem Server')}</h2><small>{count(outside(shown) + farther.length)}</small></div>
        {@render more()}
        {#if shown.out.artists.length}<Rail title={t('Künstler|Viele')} shape="cover">{#each shown.out.artists as a (a.mbid)}<ArtistTile artist={a} asked={a.requested} />{/each}</Rail>{/if}
        {#if shown.out.albums.length}<Rail title={t('Alben')} shape="cover">{#each shown.out.albums as a (a.mbid)}<ReleaseTile release={a} asked={a.requested} named />{/each}</Rail>{/if}
      {:else if shown.down && songs.is === 'coming'}{@render more()}
      {:else if shown.down || songs.is === 'down'}<p class="s-hint">{here(shown) ? '' : t('Auf deinem Server gibt es dazu nichts.')} {t('Was nicht auf deinem Server ist, lässt sich gerade nicht suchen. Versuch es später noch mal.')}</p>{/if}
    </div>
  {:else}
    <StateView state={other(view)} retry={() => live.retry()}>
      {#snippet skeleton()}{@render bones()}{/snippet}
      {#snippet empty()}
        {#if view.kind === 'empty' && songs.is === 'coming'}{@render bones()}
        {:else if view.kind === 'empty' && songs.is === 'down'}<p class="s-hint">{t('Auf deinem Server gibt es dazu nichts.')} {t('Was nicht auf deinem Server ist, lässt sich gerade nicht suchen. Versuch es später noch mal.')}</p>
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
  .best {
    max-width: var(--size-read-width);
  }

  .s-hint {
    font-size: var(--p-15);
    line-height: var(--p-21);
    color: var(--color-text-secondary);
  }
</style>
