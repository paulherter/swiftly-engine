<script lang="ts">
  import { onMount } from 'svelte';
  import { resolve } from '$app/paths';
  import { v1 } from '#lib/api/client';
  import { musicHomeSoon } from '#lib/state/music-home';
  import type { AlbumCard, MusicHome } from '#lib/api/music';
  import { t } from '#lib/i18n';
  import { mixName, mixSub } from '#lib/music-radio';
  import { stands } from '#lib/state/ground.svelte';
  import { keepShown, loading, recall, remember, settle, type Load } from '#lib/state/load';
  import { musicFlag } from '#lib/state/music.svelte';
  import AppCard from '#lib/ui/AppCard.svelte';
  import Rail from '#lib/ui/Rail.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import { fetchAndPlay } from '#lib/ui/music/actions';
  import Again from '#lib/ui/music/Again.svelte';
  import Genres from '#lib/ui/music/Genres.svelte';
  import MusicEmpty from '#lib/ui/music/MusicEmpty.svelte';
  import MusicTile from '#lib/ui/music/MusicTile.svelte';
  import Outside from '#lib/ui/music/Outside.svelte';

  // Start of the music half (app: WideStartPage.swift): nine titles to go on with, what is new in the world, then the rails.
  let view = $state<Load<MusicHome>>(recall<MusicHome>('music') ?? loading);
  let none = $state(false);
  async function load() {
    const next = await settle(musicHomeSoon, (d) => !d.summary.available || d.summary.albumCount === 0);
    none = next.kind === 'empty' && !musicFlag.available;
    view = keepShown(view, next);
    remember('music', view);
  }
  onMount(() => void load());

  // Always nine: what was heard last, then what is heard often and what came last.
  const nine = (d: MusicHome): AlbumCard[] => {
    const all = new Map<string, AlbumCard>();
    for (const a of [...d.recentlyHeard, ...d.recentlyPlayed, ...d.frequent, ...d.added]) if (all.size < 9 && !all.has(a.id)) all.set(a.id, a);
    return [...all.values()];
  };
  const first = $derived(view.kind === 'ready' ? nine(view.data).find((a) => a.cover)?.cover : undefined);
  stands(() => (view.kind === 'loading' ? undefined : first ? { kind: 'glow', cover: first } : { kind: 'plain' }));
</script>

<svelte:head><title>{t('Musik')} · Swiftly</title></svelte:head>

{#snippet albums(title: string, list: AlbumCard[], all = '')}
  {#if list.length}<Rail {title} all={list.length > 3 ? all : ''} shape="cover">{#each list as a (a.id)}<MusicTile album={a} />{/each}</Rail>{/if}
{/snippet}

<div class="content s-page">
  {#if view.kind === 'ready'}
    {@const d = view.data}
    <Again albums={nine(d)} />
    <Outside />
    {#if d.mixes.length}
      <Rail title={t('Deine Mixe')} shape="cover">
        {#each d.mixes as m (m.id)}<MusicTile href={resolve('/music/mix/[id]', { id: m.id })} cover={m.cover} name={mixName(m)} sub={mixSub(m)} of={`mix:${m.id}`} onplay={() => void fetchAndPlay({ first: () => v1.musicMix(m.id) }, `mix:${m.id}`)} />{/each}
      </Rail>
    {/if}
    {@render albums(t('Zuletzt hinzugefügt'), d.added, `${resolve('/music/albums')}?sort=newest`)}
    {@render albums(t('Oft gehört'), d.frequent)}
    {@render albums(t('Mal wieder hören'), d.random)}
    {#if d.genres.length}
      <section>
        <div class="rail-head"><h2>{t('Genres')}</h2></div>
        <Genres names={d.genres} />
      </section>
    {/if}
    <AppCard music row />
  {:else}
    <StateView state={view} retry={load}>
      {#snippet skeleton()}
        <div class="s-again9"><div class="rail-head"><span class="s-sk s-c s-bar"></span></div><div>{#each Array(9) as _, i (i)}<span class="s-way"><span class="s-art s-sk s-c"></span><span class="s-sk s-c s-bar"></span></span>{/each}</div></div>
        <div class="track cover" aria-hidden="true">{#each Array(8) as _, i (i)}<div class="s-tile"><span class="s-art s-sk s-c"></span><span class="s-sk s-c s-bar"></span></div>{/each}</div>
      {/snippet}
      {#snippet empty()}<MusicEmpty why={none ? 'none' : 'library'} />{/snippet}
    </StateView>
    {#if view.kind === 'empty'}<Outside />{/if}
  {/if}
</div>
