<script lang="ts">
  import { page } from '$app/state';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { engineUrl } from '#lib/api/client';
  import { t } from '#lib/i18n';
  import { known } from '#lib/outside-music';
  import { loading } from '#lib/state/load';
  import { frame } from '#lib/state/frame.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { OutArtist } from '#lib/state/out-artist.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import ArtistDetail from '#lib/ui/music/ArtistDetail.svelte';
  import ArtistRows from '#lib/ui/music/ArtistRows.svelte';
  import Ask from '#lib/ui/music/Ask.svelte';
  import Page from '#lib/ui/music/Page.svelte';

  // An artist who is not on this server: the same head and rows as on the page of one who is. Name and picture come from the tile. An album is the usual
  // thing to ask for, so its tile leads to its page; everything at once is a second, quieter button that names the number first.
  const id = $derived(page.params.id ?? '');
  const out = new OutArtist(() => id);
  const base = $derived(known(id));
  const name = $derived(out.artist?.name ?? base?.name ?? out.row?.title ?? '');
  // Somebody who came to the server has one page, the one there. A number of a tile leads here also when their artist is here already.
  $effect(() => {
    const here = out.artist?.libraryArtistId;
    if (here) void goto(resolve('/music/artist/[id]', { id: here }), { replace: true });
  });
  $effect(() => void (frame.title = name));
  stands(() => ({ kind: 'plain' }));
  // Every artist has a picture on demand; without one the sign for a person stays.
  const url = $derived(engineUrl(base?.url ?? `/swiftly/v1/music/artist-picture/${id}`));
  const wide = $derived(engineUrl(`/swiftly/v1/music-requests/artists/${id}/wide`));
</script>

<svelte:head><title>{name || t('Künstler')} · Swiftly</title></svelte:head>

{#if !name}<Page view={out.view} retry={out.load} artist>{#snippet ready()}{/snippet}</Page>
{:else}
  <ArtistDetail title={name} {url} {wide} facts={[out.artist?.disambiguation, t('Nicht auf deinem Server')].filter(Boolean).join(' · ')}>
    {#snippet ask()}{#if out.open || out.stand}<Ask kind="artist" mbid={id} title={name} request={out.stand} row={out.row} count={out.open} partial={out.partial} changed={out.took} look={out.look} />{/if}{/snippet}
    <ArtistRows {out} mbid={id} />
    {#if out.view.kind === 'ready' && (out.albums.length || !out.partial)}
      {#if !out.albums.length}<p class="wquiet">{t('Zu diesem Künstler sind keine Alben bekannt.')}</p>{/if}
    {:else}<StateView state={out.view.kind === 'ready' ? loading : out.view} retry={out.load}>{#snippet skeleton()}<div class="wait">{#each Array(6) as _, i (i)}<span class="s-sk s-c"></span>{/each}</div>{/snippet}</StateView>{/if}
  </ArtistDetail>
{/if}

<style>
  .wait {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(var(--p-140), 1fr));
    gap: var(--p-16);
  }

  .wait span {
    aspect-ratio: 1;
  }
</style>
