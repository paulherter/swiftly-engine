<script lang="ts">
  import { page } from '$app/state';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { v1 } from '#lib/api/client';
  import type { AlbumCard, AlbumPage } from '#lib/api/music';
  import { t } from '#lib/i18n';
  import { albumFacts, discGroups } from '#lib/music-rules';
  import { openMenu } from '#lib/parts/menu';
  import { frame } from '#lib/state/frame.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { likes } from '#lib/state/likes.svelte';
  import { loading, settle, type Load } from '#lib/state/load';
  import Rail from '#lib/ui/Rail.svelte';
  import { playAll } from '#lib/ui/music/actions';
  import { adminRows } from '#lib/ui/music/admin-rows.svelte';
  import Detail from '#lib/ui/music/Detail.svelte';
  import MusicTile from '#lib/ui/music/MusicTile.svelte';
  import Page from '#lib/ui/music/Page.svelte';
  import { addToPlaylist } from '#lib/ui/music/Plus.svelte';
  import { playLast, playNext, startMix } from '#lib/ui/music/song-menu';
  import Songs from '#lib/ui/music/Songs.svelte';

  // An album (app: WideAlbumPage.swift): the head, the songs by discs, then more of the same artist.
  let view = $state<Load<AlbumPage>>(loading);
  let others = $state.raw<AlbumCard[]>([]);
  const id = $derived(page.params.id ?? '');
  async function load() {
    const i = id;
    const next = await settle(() => v1.musicAlbum(i));
    if (i !== id) return;
    view = next;
    others = [];
    const by = next.kind === 'ready' && next.data.album.artist;
    if (by) v1.musicArtist(by.id).then((a) => i === id && (others = a.albums.filter((x) => x.id !== i)), () => {});
  }
  $effect(() => {
    void id;
    view = loading;
    void load();
  });
  const album = $derived(view.kind === 'ready' ? view.data.album : undefined);
  $effect(() => { if (album) frame.title = album.title; });
  stands(() => (album ? (album.cover ? { kind: 'cover', cover: album.cover } : { kind: 'plain' }) : undefined));
  const menu = (b: HTMLElement, d: AlbumPage) =>
    openMenu(b, {
      title: d.album.title,
      sub: d.album.artist?.name,
      rows: [
        { n: 'next', label: t('Als Nächstes'), pick: () => playNext(d.tracks) },
        { n: 'queue', label: t('Ans Ende der Warteschlange'), pick: () => playLast(d.tracks) },
        { n: 'sparkle', label: t('Mix starten'), pick: () => void startMix(d.album.id) },
        'line',
        { n: 'plus', label: t('Zu Playlist hinzufügen'), pick: () => addToPlaylist(d.tracks.map((x) => x.id)) },
        ...(d.album.artist ? (['line', { n: 'person', label: t('Zu {name}', { name: d.album.artist.name }), pick: () => void goto(resolve('/music/artist/[id]', { id: d.album.artist!.id })) }] as const) : []),
        ...adminRows(d, () => void load())
      ]
    });
</script>

<svelte:head><title>{album?.title ?? t('Album')} · Swiftly</title></svelte:head>

<Page {view} retry={load}>
  {#snippet ready(d)}
    {@const by = d.album.artist}
    {#snippet line()}{#if by}<a href={resolve('/music/artist/[id]', { id: by.id })}>{by.name}</a>{/if}{/snippet}
    <Detail
      title={d.album.title}
      cover={d.album.cover}
      line={by ? line : undefined}
      facts={albumFacts(d)}
      play={d.tracks.length ? () => playAll(d.tracks, `album:${d.album.id}`) : undefined}
      shuffle={() => playAll(d.tracks, `album:${d.album.id}`, true)}
      keep={{ on: likes.has(d.album), toggle: () => void likes.set(d.album, !likes.has(d.album)) }}
      more={(b) => menu(b, d)}
    >
      <div>
        {#each discGroups(d.tracks, d.discCount) as g (g.disc ?? 0)}
          {#if g.disc !== null}<h2 class="s-disc">{t('CD {n}', { n: g.disc })}</h2>{/if}
          <Songs kind="album" tracks={g.tracks} by={by?.name} here={d.album.id} source="album:{d.album.id}" all={d.tracks} />
        {/each}
      </div>
      {#if others.length && by}
        <Rail title={t('Mehr von {name}', { name: by.name })} all={others.length > 4 ? resolve('/music/artist/[id]', { id: by.id }) : ''} shape="cover">
          {#each others as a (a.id)}<MusicTile album={a} sub={a.year ? String(a.year) : ''} />{/each}
        </Rail>
      {/if}
    </Detail>
  {/snippet}
</Page>
