<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { resolve } from '$app/paths';
  import { v1 } from '#lib/api/client';
  import type { AlbumCard, MusicHome, NewReleases } from '#lib/api/music';
  import { t } from '#lib/i18n';
  import { mixName, mixSub } from '#lib/music-radio';
  import { toast } from '#lib/parts/toast';
  import { features } from '#lib/state/features.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { keepShown, loading, recall, remember, settle, type Load } from '#lib/state/load';
  import { musicFlag } from '#lib/state/music.svelte';
  import { cachedReleases, loadReleases } from '#lib/state/new-releases';
  import Rail from '#lib/ui/Rail.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import { fetchAndPlay } from '#lib/ui/music/actions';
  import Again from '#lib/ui/music/Again.svelte';
  import Genres from '#lib/ui/music/Genres.svelte';
  import MusicEmpty from '#lib/ui/music/MusicEmpty.svelte';
  import MusicTile from '#lib/ui/music/MusicTile.svelte';
  import ReleaseTile from '#lib/ui/music/ReleaseTile.svelte';

  // Start of the music half (app: WideStartPage.swift): nine titles to go on with, then the rails.
  let view = $state<Load<MusicHome>>(recall<MusicHome>('music') ?? loading);
  let none = $state(false);
  async function load() {
    const next = await settle(() => v1.musicHome(), (d) => !d.summary.available || d.summary.albumCount === 0);
    none = next.kind === 'empty' && !musicFlag.available;
    view = keepShown(view, next);
    remember('music', view);
  }
  // What came out lately is asked of an outside catalogue, and only where music may be fetched. It has its own state: when it fails, only this row stays away.
  let news = $state<NewReleases | null>(cachedReleases());
  let retry: ReturnType<typeof setTimeout> | undefined;
  let tries = 0;
  const askNews = () =>
    void loadReleases().then((r) => {
      if (r.kind !== 'ready') return;
      news = r.data;
      const wait = r.data.retryAfterSecs;
      if (wait !== undefined && tries++ < 3) retry = setTimeout(askNews, Math.min(Math.max(wait, 5), 120) * 1000);
    });
  onMount(() => {
    void load();
    if (features.music) askNews();
  });
  onDestroy(() => clearTimeout(retry));

  // Always nine: what was heard last, then what is heard often and what came last.
  const nine = (d: MusicHome): AlbumCard[] => {
    const all = new Map<string, AlbumCard>();
    for (const a of [...d.recentlyHeard, ...d.recentlyPlayed, ...d.frequent, ...d.added]) if (all.size < 9 && !all.has(a.id)) all.set(a.id, a);
    return [...all.values()];
  };
  const first = $derived(view.kind === 'ready' ? nine(view.data).find((a) => a.cover)?.cover : undefined);
  stands(() => (view.kind === 'loading' ? undefined : first ? { kind: 'glow', cover: first } : { kind: 'plain' }));
  const wish = (r: { mbid: string; title: string; artist?: string }) => {
    if (!musicFlag.rights?.request) return;
    v1.musicRequest('album', r.mbid, r.title, r.artist).then(
      () => void toast(t('Angefragt: {title}', { title: r.title })),
      () => void toast(t('Das hat nicht geklappt'), 'warn')
    );
  };
</script>

<svelte:head><title>{t('Musik')} · Swiftly</title></svelte:head>

{#snippet albums(title: string, list: AlbumCard[], all = '')}
  {#if list.length}<Rail {title} all={list.length > 3 ? all : ''} shape="cover">{#each list as a (a.id)}<MusicTile album={a} />{/each}</Rail>{/if}
{/snippet}

<div class="content s-page">
  {#if view.kind === 'ready'}
    {@const d = view.data}
    <Again albums={nine(d)} />
    {#if d.mixes.length}
      <Rail title={t('Deine Mixe')} shape="cover">
        {#each d.mixes as m (m.id)}<MusicTile href={resolve('/music/mix/[id]', { id: m.id })} cover={m.cover} name={mixName(m)} sub={mixSub(m)} onplay={() => void fetchAndPlay(v1.musicMix(m.id), `mix:${m.id}`)} />{/each}
      </Rail>
    {/if}
    {@render albums(t('Zuletzt hinzugefügt'), d.added, `${resolve('/music/albums')}?sort=newest`)}
    {@render albums(t('Oft gehört'), d.frequent)}
    {#if news?.available && news.items.length}
      <Rail title={news.title || t('Neu erschienen')} shape="cover">{#each news.items as r (r.mbid)}<ReleaseTile release={r} canAsk={musicFlag.rights?.request === true} onask={() => wish(r)} />{/each}</Rail>
    {/if}
    {@render albums(t('Mal wieder hören'), d.random)}
    {#if d.genres.length}
      <section>
        <div class="rail-head"><h2>{t('Genres')}</h2></div>
        <Genres names={d.genres} />
      </section>
    {/if}
  {:else}
    <StateView state={view} retry={load}>
      {#snippet skeleton()}
        <div class="s-again9"><div class="rail-head"><span class="s-sk s-c s-bar"></span></div><div>{#each Array(9) as _, i (i)}<span class="s-way"><span class="s-art s-sk s-c"></span><span class="s-sk s-c s-bar"></span></span>{/each}</div></div>
        <div class="track cover" aria-hidden="true">{#each Array(8) as _, i (i)}<div class="s-tile"><span class="s-art s-sk s-c"></span><span class="s-sk s-c s-bar"></span></div>{/each}</div>
      {/snippet}
      {#snippet empty()}<MusicEmpty why={none ? 'none' : 'library'} />{/snippet}
    </StateView>
  {/if}
</div>
