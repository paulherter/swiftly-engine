<script lang="ts">
  import { page } from '$app/state';
  import { engineUrl, v1 } from '#lib/api/client';
  import type { AlbumCard, ArtistCard, ArtistPage } from '#lib/api/music';
  import { t } from '#lib/i18n';
  import { songCount } from '#lib/music-library-rules';
  import { albumCount } from '#lib/music-rules';
  import Btn from '#lib/parts/Btn.svelte';
  import { frame } from '#lib/state/frame.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { likes } from '#lib/state/likes.svelte';
  import { artistPage } from '#lib/pages';
  import { Visit } from '#lib/state/visit.svelte';
  import { musicFlag } from '#lib/state/music.svelte';
  import { OutArtist } from '#lib/state/out-artist.svelte';
  import { session } from '#lib/state/session.svelte';
  import Rail from '#lib/ui/Rail.svelte';
  import About from '#lib/ui/music/About.svelte';
  import { artistTracks, fetchAndPlay } from '#lib/ui/music/actions';
  import { adminRows } from '#lib/ui/music/admin-rows.svelte';
  import ArtistDetail from '#lib/ui/music/ArtistDetail.svelte';
  import ArtistRows from '#lib/ui/music/ArtistRows.svelte';
  import Ask from '#lib/ui/music/Ask.svelte';
  import MusicTile from '#lib/ui/music/MusicTile.svelte';
  import Page from '#lib/ui/music/Page.svelte';

  // An artist (app: WideArtistPage.swift): the head and the rows every artist has, the text with its sources. An artist who
  // is not on the server has the same rows (`requests/artist`).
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
  // Their other half, what is not here, only for who may ask for it. A guest and an artist without a number in the tags are known by one
  // of their songs.
  let looked = $state('');
  const may = $derived(!!musicFlag.rights?.request);
  const mbid = $derived(may ? artist?.mbid || looked : '');
  $effect(() => {
    const i = id;
    looked = '';
    if (!may || !artist || artist.mbid) return;
    v1.outPerson(i).then((r) => i === id && (looked = r.mbid ?? ''), () => {});
  });
  const out = new OutArtist(() => mbid);
  // Without a number in the tags the engine knows it only by the one that was looked up.
  const wide = $derived(engineUrl(artist && !artist.mbid && looked ? `/swiftly/v1/music-requests/artists/${looked}/wide` : `/swiftly/v1/music/artists/${id}/wide`));
  const source = $derived(`artist:${id}`);
  const heard = (d: ArtistPage) => (d.topTracks?.length ? Promise.resolve(d.topTracks) : artistTracks(id));
</script>

<svelte:head><title>{artist?.name ?? t('Künstler')} · Swiftly</title></svelte:head>

<Page {view} of={visit.id} retry={visit.load} artist>
  {#snippet ready(d)}
    {@const songs = d.trackCount ?? d.artist.trackCount}
    <ArtistDetail
      title={d.artist.name}
      cover={d.artist.cover}
      {wide}
      facts={[d.albums.length ? albumCount(d.albums.length) : '', songs ? songCount(songs) : ''].filter(Boolean).join(' · ')}
      play={songs ? () => void fetchAndPlay(heard(d), source) : undefined}
      shuffle={() => void fetchAndPlay(artistTracks(id), source, true)}
      keep={{ on: likes.has(d.artist), toggle: () => void likes.set(d.artist, !likes.has(d.artist)) }}
    >
      {#snippet ask()}{#if mbid && (out.open || out.stand)}<Ask kind="artist" {mbid} title={d.artist.name} request={out.stand} row={out.row} count={out.open} partial={out.partial} changed={out.took} look={out.look} />{/if}{/snippet}
      <ArtistRows {out} {mbid} {id} albums={d.albums} top={d.topTracks} alike={related.similar} {source} />
      {#if related.appearsOn.length}<Rail title={t('Erscheint auf')} shape="cover">{#each related.appearsOn as a (a.id)}<MusicTile album={a} />{/each}</Rail>{/if}
      {#if d.overview || d.pictureCredit}<About {d} />{/if}
      {#if session.user?.isAdmin}<div class="s-chips">{#each adminRows(d, () => void visit.load()) as r, i (i)}{#if r !== 'line'}<Btn kind="side" compact n={r.n} onclick={r.pick}>{r.label}</Btn>{/if}{/each}</div>{/if}
    </ArtistDetail>
  {/snippet}
</Page>
