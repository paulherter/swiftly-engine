<script lang="ts">
  import { page } from '$app/state';
  import { resolve } from '$app/paths';
  import { v1 } from '#lib/api/client';
  import type { AlbumCard, ArtistCard, ArtistPage, OutAlbum } from '#lib/api/music';
  import { t } from '#lib/i18n';
  import { songCount } from '#lib/music-library-rules';
  import { albumCount } from '#lib/music-rules';
  import { notHereAlbums } from '#lib/outside-music';
  import Btn from '#lib/parts/Btn.svelte';
  import { frame } from '#lib/state/frame.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { likes } from '#lib/state/likes.svelte';
  import { artistPage } from '#lib/pages';
  import { Visit } from '#lib/state/visit.svelte';
  import { musicFlag } from '#lib/state/music.svelte';
  import { session } from '#lib/state/session.svelte';
  import Rail from '#lib/ui/Rail.svelte';
  import About from '#lib/ui/music/About.svelte';
  import { artistTracks, fetchAndPlay } from '#lib/ui/music/actions';
  import { adminRows } from '#lib/ui/music/admin-rows.svelte';
  import Detail from '#lib/ui/music/Detail.svelte';
  import MusicTile from '#lib/ui/music/MusicTile.svelte';
  import ReleaseTile from '#lib/ui/music/ReleaseTile.svelte';
  import Page from '#lib/ui/music/Page.svelte';
  import Songs from '#lib/ui/music/Songs.svelte';

  // An artist (app: WideArtistPage.swift): the round picture, the songs heard most, the albums, who sounds alike, the text with its sources.
  const visit = new Visit(artistPage, () => page.params.id ?? '');
  const view = $derived(visit.view);
  const id = $derived(visit.id);
  // Asked on its own: the page does not wait for it, and without an answer only these rows stay away.
  let related = $state<{ similar: ArtistCard[]; appearsOn: AlbumCard[] }>({ similar: [], appearsOn: [] });
  $effect(() => {
    const i = id;
    related = { similar: [], appearsOn: [] };
    v1.musicRelated(i).then((r) => i === id && (related = r), () => {});
  });
  const artist = $derived(view.kind === 'ready' ? view.data.artist : undefined);
  $effect(() => { if (artist) frame.title = artist.name; });
  stands(() => (artist ? (artist.cover ? { kind: 'cover', cover: artist.cover } : { kind: 'plain' }) : undefined));
  // The albums that are not here, for who may ask for them; the page never waits for them. They are asked for once their row comes
  // near: looking them up is slow, and most visits never get there.
  let away = $state<OutAlbum[]>([]);
  let spot = $state<HTMLElement>();
  const mbid = $derived(artist?.mbid);
  $effect(() => {
    const m = mbid;
    away = [];
    if (!m || !spot || !musicFlag.rights?.request) return;
    const io = new IntersectionObserver((es) => {
      if (!es.some((e) => e.isIntersecting)) return;
      io.disconnect();
      v1.outArtist(m).then((r) => m === mbid && (away = r.albums), () => {});
    }, { rootMargin: '600px' });
    io.observe(spot);
    return () => io.disconnect();
  });
  const source = $derived(`artist:${id}`);
  // The albums and what is no album, each in a rail of its own, as in the app.
  const small = (k?: string) => k === 'single' || k === 'ep';
</script>

<svelte:head><title>{artist?.name ?? t('Künstler')} · Swiftly</title></svelte:head>

<Page {view} of={visit.id} retry={visit.load} round>
  {#snippet ready(d)}
    {@const songs = d.trackCount ?? d.artist.trackCount}
    {@const top = (d.topTracks ?? []).slice(0, 5)}
    {@const albums = d.albums.filter((a) => !small(a.kind))}
    {@const missing = notHereAlbums(away, d.albums)}
    {@const singles = d.albums.filter((a) => small(a.kind))}
    <Detail
      title={d.artist.name}
      cover={d.artist.cover}
      round
      facts={[d.albums.length ? albumCount(d.albums.length) : '', songs ? songCount(songs) : ''].filter(Boolean).join(' · ')}
      play={songs ? () => void fetchAndPlay(d.topTracks?.length ? Promise.resolve(d.topTracks) : artistTracks(id), source) : undefined}
      shuffle={() => void fetchAndPlay(artistTracks(id), source, true)}
      keep={{ on: likes.has(d.artist), toggle: () => void likes.set(d.artist, !likes.has(d.artist)) }}
    >
      {#if top.length}
        <section>
          <div class="rail-head"><h2>{t('Top-Songs')}</h2><div class="more"><a class="all" href="{resolve('/music/songs')}?artist={d.artist.id}" aria-label="{t('Top-Songs')}, {t('Alle')}">{t('Alle')} ›</a></div></div>
          <Songs tracks={top} here={d.artist.id} {source} />
        </section>
      {/if}
      {#if albums.length}<Rail title={t('Alben')} shape="cover">{#each albums as a (a.id)}<MusicTile album={a} sub={a.year ? String(a.year) : ''} />{/each}</Rail>{/if}
      {#if singles.length}<Rail title={t('Singles & EPs')} shape="cover">{#each singles as a (a.id)}<MusicTile album={a} sub={a.year ? String(a.year) : ''} />{/each}</Rail>{/if}
      {#if missing.length}<Rail title={t('Nicht auf deinem Server')} shape="cover">{#each missing as a (a.mbid)}<ReleaseTile release={a} asked={a.requested} />{/each}</Rail>{/if}
      {#if d.artist.mbid}<div class="spot" bind:this={spot}></div>{/if}
      {#if related.similar.length}<Rail title={t('Ähnliche Künstler')} shape="cover">{#each related.similar as a (a.id)}<MusicTile artist={a} />{/each}</Rail>{/if}
      {#if related.appearsOn.length}<Rail title={t('Erscheint auf')} shape="cover">{#each related.appearsOn as a (a.id)}<MusicTile album={a} />{/each}</Rail>{/if}
      {#if d.overview || d.pictureCredit}<About {d} />{/if}
      {#if session.user?.isAdmin}<div class="s-chips">{#each adminRows(d, () => void visit.load()) as r, i (i)}{#if r !== 'line'}<Btn kind="side" compact n={r.n} onclick={r.pick}>{r.label}</Btn>{/if}{/each}</div>{/if}
    </Detail>
  {/snippet}
</Page>

<style>
  /* nothing to see: it takes no distance of its own in the column */
  .spot {
    margin-top: calc(-1 * var(--space-rail));
  }
</style>
