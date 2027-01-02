<script lang="ts">
  import Btn from '#lib/parts/Btn.svelte';
  import State from '#lib/parts/State.svelte';
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import Rail from '#lib/ui/Rail.svelte';
  import Glow from '#lib/ui/Glow.svelte';
  import Tile from '#lib/ui/Tile.svelte';
  import AppCard from '#lib/ui/AppCard.svelte';
  import HomeWish from '#lib/ui/HomeWish.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import { v1 } from '#lib/api/client';
  import type { Home, Item, Library } from '#lib/api/types';
  import { settle, loading, recall, remember, keepShown, type Load } from '#lib/state/load';
  import { count } from '#lib/format';
  import { seriesOf } from '#lib/api/series';
  import { continueRow, episodeCode, hasPicture, type SeriesRef } from '#lib/home-rules';
  import { meApi, type HomeLayoutRow } from '#lib/api/me';
  import { arrangeHome, latestId, ARRIVED, BECAUSE, CONTINUE, MINE, NEXT_UP, type Row, latestKind, latestName } from '#lib/home-layout';
  import { session } from '#lib/state/session.svelte';
  import { homeWithoutShelves, withoutShelves } from '#lib/state/shelves';
  import { homeWish } from '#lib/state/home-wish.svelte';
  import { news } from '#lib/state/library-news.svelte';
  import { marks } from '#lib/state/marks.svelte';
  import { t } from '#lib/i18n';
  import { keepStep, keptStep } from '#lib/setup/wizard';

  // `series`: the series of every episode on the page (by episode id). The Player's home page has no hero (Sources/Shared/HomeView.swift): a title and the rails.
  type Data = { home: Home; series: Record<string, SeriesRef>; layout: HomeLayoutRow[] };
  // What the libraries are doing: files read so far / files found, when the engine knows them.
  type Scan = { scanning: boolean; done: number; total: number };
  let scan = $state<Scan>({ scanning: false, done: 0, total: 0 });
  let view = $state<Load<Data>>(recall<Data>('home') ?? loading);
  // Seen before: the page is just there. Else its rows come up.
  const fresh = !recall('home');

  const canAddFolder = $derived(session.user?.isAdmin === true);

  const homeOrder = (h: Home, layout: HomeLayoutRow[]): Row[] =>
    arrangeHome([ARRIVED, CONTINUE, NEXT_UP, MINE].map((id) => ({ id, label: '' })).concat(h.latest.map((r) => ({ id: latestId(r.libraryId), label: r.name })), { id: BECAUSE, label: '' }), layout);
  const isEmpty = (d: Data) => !d.home.continueWatching.length && !d.home.nextUp.length && d.home.latest.every((r) => !r.items.length);

  async function fetchData(): Promise<Data> {
    homeWish.ahead();
    // A layout that can not be read never blocks the home: the default order shows.
    const [all, libs, layout] = await Promise.all([v1.home(), v1.libraries(), meApi.homeLayout().then((l) => l.sections).catch(() => [] as HomeLayoutRow[])]);
    const home = homeWithoutShelves(all, libs);
    const busy = withoutShelves(libs).filter((l: Library) => l.scanState === 'scanning');
    scan = { scanning: busy.length > 0, done: busy.reduce((n, l) => n + (l.scanDone ?? 0), 0), total: busy.reduce((n, l) => n + (l.scanTotal ?? 0), 0) };
    const [series] = await Promise.all([all.series ?? seriesOf([...home.continueWatching, ...home.nextUp]).catch(() => ({})), homeWish.load(all.requests)]);
    return { home, series, layout };
  }
  async function load() {
    view = recall<Data>('home') ?? loading;
    const next = await settle(fetchData, isEmpty);
    remember('home', next);
    view = keepShown(view, next);
  }
  // An empty server that is still reading its folders is not an error: ask again (without a flash) until it shows something.
  $effect(() => {
    if (view.kind !== 'empty' || !scan.scanning) return;
    const h = setTimeout(async () => {
      const next = await settle(fetchData, isEmpty);
      if (next.kind === 'ready' || next.kind === 'empty') view = next;
    }, 3000);
    return () => clearTimeout(h);
  });
  // A change on a tile (watched, out of "Weiterschauen") moves the rows: the server says how.
  let seen = marks.rev;
  $effect(() => {
    if (marks.rev === seen) return;
    seen = marks.rev;
    void load();
  });
  // A title that was deleted, here or elsewhere: its tile goes at once, and the server says what moves up.
  let heard = news.rev;
  $effect(() => {
    if (news.rev === heard) return;
    heard = news.rev;
    void load();
  });
  const there = (h: Home): Home => ({ ...h, continueWatching: news.still(h.continueWatching), nextUp: news.still(h.nextUp), latest: h.latest.map((r) => ({ ...r, items: news.still(r.items) })), because: h.because && { ...h.because, items: news.still(h.because.items) } });
  const pct = $derived(scan.total > 0 ? Math.min(1, scan.done / scan.total) : 0);
  // The set-up was left half way in this browser (the bare address opened again): it goes on where it was.
  async function resumeSetup() {
    if (!session.user?.isAdmin || !keptStep()) return;
    const sys = await v1.system().catch(() => null);
    if (sys?.setupPending) await goto(resolve('/setup'), { replace: true });
    else if (sys) keepStep(null);
  }
  onMount(() => {
    void resumeSetup();
    void load();
    return homeWish.watch();
  });
</script>

{#snippet addFolder()}<Btn compact n="plus" href="{resolve('/')}settings/libraries">{t('Ordner hinzufügen')}</Btn>{/snippet}

<svelte:head><title>Swiftly</title></svelte:head>

{#if view.kind === 'loading'}<Glow />{/if}
{#if view.kind === 'ready'}
  {@const h = there(view.data.home)}
  {@const sr = view.data.series}
  {@const order = homeOrder(h, view.data.layout)}
  {#snippet rails()}
    {@const lead = h.continueWatching[0] ?? h.nextUp[0] ?? h.latest.find((x) => x.items.length)?.items[0]}
    {#if lead}{@const of = sr[lead.id] ?? lead}{#if hasPicture(of.images, 'primary')}<Glow id={of.id} {of} />{/if}{/if}
    <div class="content pad-top rows" class:enter={fresh}>
      <h1 class="libtitle home">{t('Start')}</h1>
      {#each order as r (r.id)}
        {#if !r.hidden}
          {#if r.id === CONTINUE && h.continueWatching.length}
            <Rail title={t('Weiterschauen')} shape="land">
              {#each h.continueWatching as i (i.id)}<Tile item={i} shape="land" sub={continueRow(i)} series={sr[i.id]} from="continue" />{/each}
            </Rail>
          {:else if r.id === NEXT_UP && h.nextUp.length}
            <Rail title={t('Nächste Folge')}>
              {#each h.nextUp as i (i.id)}<Tile item={i} sub={episodeCode(i)} series={sr[i.id]} from="next" />{/each}
            </Rail>
          {:else if r.id === ARRIVED}
            <HomeWish part="arrived" />
          {:else if r.id === MINE}
            <HomeWish part="mine" />
          {:else if r.id === BECAUSE && h.because?.items.length}
            <Rail title={t('Weil du {title} gesehen hast', { title: h.because.title })}>
              {#each h.because.items as i (i.id)}<Tile item={i} />{/each}
            </Rail>
          {:else if r.id.startsWith('latest:')}
            {@const row = h.latest.find((x) => latestId(x.libraryId) === r.id)}
            {#if row?.items.length}
              {@const kind = latestKind(row)}
              {@const name = latestName(row, h.latest)}
              <Rail
                title={t(name.title, { name: name.name })}
                all={kind === 'movie' ? resolve('/library/[kind]', { kind: 'movies' }) : kind === 'series' ? resolve('/library/[kind]', { kind: 'series' }) : ''}
              >
                {#each row.items as i (i.id)}<Tile item={i} />{/each}
              </Rail>
            {/if}
          {/if}
        {/if}
      {/each}
      <AppCard music={false} row />
    </div>
  {/snippet}
  {@render rails()}
{:else}
  <StateView state={view} retry={load}>
    {#snippet skeleton()}
      <!-- Player RailsPlaceholder: a landscape row and a poster row of pulsing fields in the tiles' own size -->
      <div class="content pad-top rows" aria-busy="true">
        <h1 class="libtitle home">{t('Start')}</h1>
        {#each ['land', 'poster', 'poster'] as shape, i (i)}
          <section class="rail">
            <span class="s-sk s-c hd"></span>
            <div class="track {shape}">
              {#each [0, 1, 2, 3, 4, 5, 6, 7, 8, 9] as n (n)}<span class="tile"><span class="pic s-c s-sk {shape}"></span><span class="s-sk s-c l1"></span><span class="s-sk s-c l2"></span></span>{/each}
            </div>
          </section>
        {/each}
      </div>
    {/snippet}
    {#snippet empty()}
      <div class="mid s-page">
        {#if scan.scanning}
          <State n="drive" title={t('Swiftly liest deine Mediathek')}>
            {#snippet ways()}
              <div class="scan">
                <div class="line" role="progressbar" aria-label={t('Swiftly liest deine Mediathek')} aria-valuemin={0} aria-valuemax={scan.total || undefined} aria-valuenow={scan.total ? scan.done : undefined}>
                  {#if scan.total > 0}<i style="transform: scaleX({pct})"></i>{:else}<i class="wait"></i>{/if}
                </div>
                <span class="num">{scan.total > 0 ? t('{done} von {total} Dateien', { done: count(scan.done), total: count(scan.total) }) : t('Swiftly sucht deine Dateien')}</span>
              </div>
            {/snippet}
          </State>
        {:else}
          <State n="folder" title={t('Noch keine Filme und Serien')} ways={canAddFolder ? addFolder : undefined} />
        {/if}
      </div>
    {/snippet}
  </StateView>
{/if}

<style>
  .rows {
    gap: 0;
  }

  .rows > :global(.rail + .rail) {
    margin-top: var(--p-36);
  }

  @media (max-width: 759px) {
    .rows {
      padding-top: calc(var(--p-80) + env(safe-area-inset-top));
    }

    /* The name stands in the line of the bar. */
    .rows > .home {
      position: absolute;
      top: calc(var(--p-16) + env(safe-area-inset-top));
      height: var(--h-top);
      margin: 0;
    }
  }

  .hd {
    width: var(--p-180);
    height: var(--p-20);
  }

  .l1,
  .l2 {
    width: 70%;
    height: var(--p-12);
    margin-top: var(--p-10);
  }

  .l2 {
    width: 40%;
    margin-top: var(--p-6);
  }

  /* A wide window says it in the side bar; the phone carries the title in the top bar row. */
  @media (min-width: 760px) {
    .home {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
    }
  }

  .mid {
    display: grid;
    min-height: 100dvh;
    place-content: center;
  }

  .scan {
    width: var(--p-320);
    max-width: 100%;
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }

  .line {
    height: var(--p-4);
    border-radius: var(--radius-pill);
    background: var(--color-overlay-hover);
    overflow: hidden;
  }

  .line i {
    display: block;
    width: 100%;
    height: 100%;
    background: var(--color-accent-base);
    transform-origin: left;
    transition: transform 400ms ease-out;
  }

  /* Total not known yet (still walking the folders): a short segment slides along. */
  .line i.wait {
    width: 30%;
    transition: none;
    animation: slide 1.4s ease-in-out infinite alternate;
  }

  @keyframes slide {
    to {
      transform: translateX(233%);
    }
  }

  .num {
    font-size: var(--p-13);
    color: var(--color-text-tertiary);
    font-variant-numeric: tabular-nums;
  }

  @media (prefers-reduced-motion: reduce) {
    .line i.wait {
      animation: none;
      transform: translateX(110%);
    }
  }
</style>
