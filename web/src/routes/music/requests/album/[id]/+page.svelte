<script lang="ts">
  import { untrack } from 'svelte';
  import { page } from '$app/state';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { engineUrl, v1 } from '#lib/api/client';
  import type { MusicRequest, OutAlbumPage, OutSong } from '#lib/api/music';
  import { t } from '#lib/i18n';
  import { songCount } from '#lib/music-library-rules';
  import { clock, releaseType } from '#lib/music-rules';
  import { known, openRequest, outArtist, requestOf, standing } from '#lib/outside-music';
  import { frame } from '#lib/state/frame.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { loading, settle, type Load } from '#lib/state/load';
  import { musicFlag } from '#lib/state/music.svelte';
  import { followMusic } from '#lib/state/music-live';
  import { newer } from '#lib/state/request-live';
  import StateView from '#lib/ui/StateView.svelte';
  import Ask from '#lib/ui/music/Ask.svelte';
  import Detail from '#lib/ui/music/Detail.svelte';
  import Page from '#lib/ui/music/Page.svelte';
  import Songs from '#lib/ui/music/Songs.svelte';

  // An album that is not on this server: what is on it, how its request stands, the button that asks for it. The head comes from the
  // tile and the button works without the outside catalogue; only the songs wait for it.
  const id = $derived(page.params.id ?? '');
  let view = $state<Load<OutAlbumPage>>(loading);
  let list = $state<MusicRequest[]>([]);
  const base = $derived(known(id));
  const row = $derived(requestOf(list, id));
  const album = $derived(view.kind === 'ready' ? view.data.album : undefined);
  const name = $derived(album?.title ?? base?.name ?? row?.title ?? '');
  const artist = $derived(album?.artist ?? base?.artist ?? row?.artist);
  const artistId = $derived(album?.artistMbid ?? base?.artistMbid);
  const cover = $derived(album?.coverUrl ?? base?.url);

  /** Counts what changed here by hand or by word of the server: an answer asked for before that is older. */
  let changes = 0;

  async function load() {
    view = loading;
    await look();
  }
  /** Reads it again without emptying the page; without an answer it stays as it is. */
  async function look() {
    const i = id;
    const before = changes;
    let [next, mine] = await Promise.all([settle(() => v1.outAlbum(i)), v1.musicRequests(!musicFlag.rights?.manage).catch(() => null)]);
    if (i !== id) return;
    // Here already, or on its way in: its own page shows more.
    if (next.kind === 'ready' && next.data.inLibrary && next.data.album.libraryAlbumId) return void goto(resolve('/music/album/[id]', { id: next.data.album.libraryAlbumId }), { replace: true });
    if (before !== changes) {
      const own = row ?? null;
      mine &&= [...(own ? [own] : []), ...mine.filter((r) => r.mbid !== i)];
      if (next.kind === 'ready') next = { kind: 'ready', data: { ...next.data, request: own } };
    }
    if (mine) list = mine;
    if (next.kind === 'ready' || view.kind !== 'ready') view = next;
  }
  $effect(() => {
    void id;
    if (musicFlag.ready) void load();
  });
  // How it stands moves by itself while the page is open.
  $effect(() => {
    if (!musicFlag.ready) return;
    void id;
    return untrack(() => followMusic({
      look,
      now: () => [standing(view.kind === 'ready' ? view.data.request : undefined, row)].filter((r) => r !== null),
      told: (r) => {
        if (r.mbid !== id) return;
        // It is here: the page in the library takes over.
        if (r.state === 'available') return void look();
        took(newer(row, r));
      },
      gone: (was) => {
        if (row?.id === was || (view.kind === 'ready' && view.data.request?.id === was)) took(null);
      }
    })).stop;
  });
  $effect(() => void (frame.title = name));
  stands(() => ({ kind: 'plain' }));
  function took(r: MusicRequest | null) {
    changes++;
    list = [...(r ? [r] : []), ...list.filter((x) => x.mbid !== id)];
    if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, request: r } };
  }
  const tracks = $derived(view.kind === 'ready' ? view.data.tracks : []);
  /** The songs as rows that can be asked for one by one, where the server can bring one alone. */
  const songs = $derived.by((): OutSong[] => {
    if (view.kind !== 'ready' || !view.data.singleSongs || !tracks.every((tr) => tr.mbid)) return [];
    const people = artist ? [{ mbid: artistId ?? undefined, name: artist }] : [];
    return tracks.map((tr) => ({ mbid: tr.mbid!, title: tr.title, artists: people, durationMs: tr.durationMs ?? undefined, coverUrl: cover, requested: tr.requested, ...(tr.inLibrary ? { libraryAlbumId: id } : { ask: { kind: 'track' as const, mbid: tr.mbid!, title: tr.title, artist } }) }));
  });
</script>

<svelte:head><title>{name || t('Album')} · Swiftly</title></svelte:head>

{#if !name}<Page {view} retry={load}>{#snippet ready()}{/snippet}</Page>
{:else}
  <Detail title={name} url={cover ? engineUrl(cover) : undefined} facts={[releaseType(album?.primaryType ?? base?.type), album?.year, tracks.length ? songCount(tracks.length) : '', t('Nicht auf deinem Server')].filter(Boolean).join(' · ')}>
    {#snippet line()}{#if artistId}<a href={outArtist({ mbid: artistId, name: artist ?? '' })}>{artist}</a>{:else}{artist ?? ''}{/if}{/snippet}
    {#snippet act()}<Ask kind="album" mbid={id} title={name} {artist} request={view.kind === 'ready' ? standing(view.data.request, row) : openRequest(list, id)} {row} changed={took} {look} />{/snippet}
    {#if songs.length}
      <Songs mixed={songs} kind="album" by={artist} />
    {:else if tracks.length}
      <ol class="songs">{#each tracks as tr, i (`${tr.disc} ${tr.number} ${i}`)}<li><span>{tr.number}</span><b>{tr.title}</b><small>{clock(tr.durationMs)}</small></li>{/each}</ol>
    {:else if view.kind === 'loading'}
      <StateView state={view} retry={load}>{#snippet skeleton()}{#each Array(6) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}{/snippet}</StateView>
    {:else}
      <p class="wquiet">{t('Die Titel lassen sich gerade nicht laden. Anfragen geht trotzdem.')}</p>
    {/if}
  </Detail>
{/if}

<style>
  .songs {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .songs li {
    display: flex;
    align-items: center;
    gap: var(--p-16);
    min-height: var(--p-44);
    border-bottom: 1px solid var(--color-line-hair);
    font-size: var(--p-15);
  }

  .songs span {
    flex: none;
    width: var(--p-24);
  }

  .songs :is(span, small) {
    font-size: var(--p-13);
    font-variant-numeric: tabular-nums;
    color: var(--color-text-secondary);
  }

  .songs b {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    font-weight: 400;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
