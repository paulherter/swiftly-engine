<script lang="ts">
  import { untrack } from 'svelte';
  import { page } from '$app/state';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { engineUrl, v1 } from '#lib/api/client';
  import type { MusicRequest, OutAlbum, OutArtistPage } from '#lib/api/music';
  import { t } from '#lib/i18n';
  import { known, openAlbums, openRequest, requestOf, standing } from '#lib/outside-music';
  import { stands } from '#lib/state/ground.svelte';
  import { loading, settle, type Load } from '#lib/state/load';
  import { musicFlag } from '#lib/state/music.svelte';
  import { followMusic, put } from '#lib/state/music-live';
  import { newer } from '#lib/state/request-live';
  import { session } from '#lib/state/session.svelte';
  import Rail from '#lib/ui/Rail.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import Ask from '#lib/ui/music/Ask.svelte';
  import Detail from '#lib/ui/music/Detail.svelte';
  import Page from '#lib/ui/music/Page.svelte';
  import ReleaseTile from '#lib/ui/music/ReleaseTile.svelte';

  // An artist who is not on this server, with the albums there are. An album is the usual thing to ask for, so its tile leads to its page;
  // everything at once is a second, quieter button that names the number first.
  const id = $derived(page.params.id ?? '');
  let view = $state<Load<OutArtistPage>>(loading);
  let list = $state<MusicRequest[]>([]);
  const base = $derived(known(id));
  const row = $derived(requestOf(list, id));
  const artist = $derived(view.kind === 'ready' ? view.data.artist : undefined);
  const stand = $derived(standing(artist?.requested, row) ?? openRequest(list, id));
  const name = $derived(artist?.name ?? base?.name ?? row?.title ?? '');
  const albums = $derived(view.kind === 'ready' ? view.data.albums : []);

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
    let [next, mine] = await Promise.all([settle(() => v1.outArtist(i)), v1.musicRequests(!musicFlag.rights?.manage).catch(() => null)]);
    if (i !== id) return;
    if (before !== changes) {
      const own = row ?? null;
      mine &&= [...(own ? [own] : []), ...mine.filter((r) => r.mbid !== i)];
      if (next.kind === 'ready') next = { kind: 'ready', data: { ...next.data, artist: { ...next.data.artist, requested: own } } };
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
      now: () => [standing(artist?.requested, row), ...albums.map((a) => a.requested ?? null)].filter((r) => r !== null),
      told: (r) => {
        if (r.mbid !== id && !albums.some((a) => a.mbid === r.mbid)) return;
        // Something is here: what is open has changed with it.
        if (r.state === 'available' || r.state === 'partially_available') return void look();
        if (r.mbid === id) return took(newer(row, r));
        list = put(list, r, { id: session.user?.id, manage: musicFlag.rights?.manage });
        if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, albums: albums.map((a) => (a.mbid === r.mbid ? { ...a, requested: r } : a)) } };
      }
    })).stop;
  });
  stands(() => ({ kind: 'plain' }));
  function took(r: MusicRequest | null) {
    changes++;
    list = [...(r ? [r] : []), ...list.filter((x) => x.mbid !== id)];
    if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, artist: { ...view.data.artist, requested: r } } };
  }
  const here = $derived(artist?.libraryArtistId);
  const small = (a: OutAlbum) => a.primaryType === 'Single' || a.primaryType === 'EP';
  const live = (a: OutAlbum) => !small(a) && !!a.secondaryTypes?.some((s) => s === 'Live' || s === 'Compilation');
  const open = $derived(openAlbums(albums).length);
</script>

<svelte:head><title>{name || t('Künstler')} · Swiftly</title></svelte:head>

{#snippet rail(title: string, some: OutAlbum[])}
  {#if some.length}<Rail {title} shape="cover">{#each some as a (a.mbid)}<ReleaseTile release={a} asked={standing(a.requested, requestOf(list, a.mbid)) ?? openRequest(list, a.mbid)} />{/each}</Rail>{/if}
{/snippet}

{#if !name}<Page {view} retry={load} round>{#snippet ready()}{/snippet}</Page>
{:else}
  <Detail title={name} url={base?.url ? engineUrl(base.url) : undefined} round facts={[artist?.disambiguation, here ? '' : t('Nicht auf deinem Server')].filter(Boolean).join(' · ')} more={here ? () => void goto(resolve('/music/artist/[id]', { id: here })) : undefined} moreWord={t('In deiner Musik')}>
    {#snippet act()}{#if open || stand}<Ask kind="artist" mbid={id} title={name} request={stand} {row} count={open} partial={view.kind === 'ready' && view.data.partial} changed={took} {look} />{/if}{/snippet}
    {#if view.kind === 'ready'}
      {@render rail(t('Alben'), albums.filter((a) => !small(a) && !live(a)))}
      {@render rail(t('Live & Sammlungen'), albums.filter(live))}
      {@render rail(t('Singles & EPs'), albums.filter(small))}
      {#if view.data.partial && albums.length}<p class="wquiet">{t('Gerade sind nur die bekanntesten Alben zu sehen.')}</p>{/if}
      {#if !albums.length}<p class="wquiet">{t('Zu diesem Künstler sind keine Alben bekannt.')}</p>{/if}
    {:else}<StateView state={view} retry={load}>{#snippet skeleton()}<div class="wait">{#each Array(6) as _, i (i)}<span class="s-sk s-c"></span>{/each}</div>{/snippet}</StateView>{/if}
  </Detail>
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
