<script lang="ts">
  import { untrack } from 'svelte';
  import { goto } from '$app/navigation';
  import { page } from '$app/state';
  import { posterUrl, v1 } from '#lib/api/client';
  import type { DiscoverCard, DiscoverDetail, RequestRow, RequestStateName } from '#lib/api/types';
  import { ageText, castRail, ratingText } from '#lib/detail-rules';
  import { queryParam } from '#lib/format';
  import { t } from '#lib/i18n';
  import { tonesOf } from '#lib/image-tone';
  import { outsideCast, outsideLine } from '#lib/outside-person';
  import { openMenu } from '#lib/parts/menu';
  import State from '#lib/parts/State.svelte';
  import { allThere, covers, hueOf, isOpen, isOpenRequest, isPast, pickRequest, requestWords, seasonMark, seasonName, seasonPicks, saysItself, stateLabel, TONES } from '#lib/requests';
  import { forget, keepShown, loading, recall, remember, type Load } from '#lib/state/load';
  import { followRequest } from '#lib/state/request-live';
  import { session } from '#lib/state/session.svelte';
  import AskedBy from '#lib/title/AskedBy.svelte';
  import Asking from '#lib/title/Asking.svelte';
  import People from '#lib/title/People.svelte';
  import SeasonAway from '#lib/title/SeasonAway.svelte';
  import SeriesTabs, { type SeriesTab } from '#lib/title/SeriesTabs.svelte';
  import TitlePage from '#lib/title/TitlePage.svelte';
  import { itemOf, libraryPage, outsideKey, outsidePage, type Outside } from '#lib/title/outside';
  import { plain, stands } from '#lib/state/ground.svelte';
  import { answer, taken } from '#lib/state/visit.svelte';
  import OutTile from '#lib/ui/OutTile.svelte';
  import Rail from '#lib/ui/Rail.svelte';
  import StateView from '#lib/ui/StateView.svelte';

  // A title that is not on the server: what it is, where its request stands, and what this person may do about it.
  // A series of which a part is here has one page only, the one in the library; it shows the missing seasons, too.
  type Data = Outside;
  type View = Load<Data> | { kind: 'off' };
  // An address without a page of its own draws nothing: until the change it stays the loading page.
  const shown = (s: Load<Outside | 'off'> | undefined): View | undefined => (s?.kind !== 'ready' ? s : s.data === 'off' ? { kind: 'off' } : s.data.to ? undefined : { kind: 'ready', data: s.data });
  const named = $derived(outsideKey(page.params.kind ?? '', page.params.id ?? '', queryParam(page.url, 'r')));
  let view = $state<View>(untrack(() => recall<Data>(`outside:${named}`) ?? shown(taken(outsidePage, named)) ?? loading));
  // Somebody who comes back finds the page as it was left, with what was done on it.
  $effect(() => {
    if (view.kind === 'ready' && view.data.d.card.tmdbId === id && view.data.d.card.kind === kind) remember(`outside:${named}`, { kind: 'ready', data: $state.snapshot(view.data) as Data });
  });
  // Until the title is there the colour one comes from stays; then the page of the title says its own.
  stands(() => (view.kind === 'loading' || view.kind === 'ready' ? undefined : plain));

  const kind = $derived(page.params.kind === 'tv' ? ('tv' as const) : ('movie' as const));
  const id = $derived(Number(page.params.id));
  const at = $derived(`${kind}${id}`);

  /** The title is here: this page becomes its page in the library, in the same place of the history. */
  async function over(to: string) {
    forget(`outside:${named}`);
    await goto(to, { replace: true });
  }
  /** `opened`: the page has just opened and may take what was fetched ahead for it. */
  async function load(opened = false) {
    const [was, key] = [at, named];
    const before = recall<Data>(`outside:${key}`);
    if (opened) view = before ?? shown(taken(outsidePage, key)) ?? loading; // seen before: shown at once, refreshed behind it
    else if (view.kind !== 'ready') view = loading;
    const r = await answer(outsidePage, key, !opened || !!before);
    if (was !== at || key !== named) return;
    if (r.kind === 'ready' && r.data !== 'off' && r.data.to) return over(r.data.to);
    const next = shown(r) ?? loading;
    view = next.kind === 'off' || view.kind === 'off' ? next : keepShown(view, next);
  }
  $effect(() => {
    void named;
    tab = 'eps';
    picked = null;
    untrack(() => void load(true));
  });

  const card = $derived(view.kind === 'ready' ? view.data.d.card : null);
  // The wide picture, else the poster, and the page in its hue; without any the title gets a hue of its own.
  const top = $derived(view.kind === 'ready' ? (view.data.d.backdrop ?? view.data.d.card.poster ?? null) : null);
  let wide = $state<string | null>(null);
  let tone = $state<number | null>(null);
  $effect(() => {
    const p = top;
    wide = null;
    tone = null;
    if (!p) return;
    void posterUrl(p, 'wide').then(async (u) => {
      const l = u ? await tonesOf(u) : [];
      if (p === top) [wide, tone] = [u, l[0] ?? (u ? null : hueOf(id))];
    });
  });
  const cast = $derived(view.kind === 'ready' ? castRail(outsideCast(view.data.d.people)) : []);
  const directors = $derived(cast.filter((p) => p.kind === 'director').map((p) => p.name));
  let similar = $state<DiscoverCard[]>([]);
  const ready = $derived(view.kind === 'ready');
  $effect(() => {
    const was = at;
    similar = [];
    if (ready) v1.discoverRecommended(kind, id).then((l) => was === at && (similar = l), () => {});
  });
  let tab = $state<SeriesTab>('eps');
  /** the season chosen in the list; before that the one that was asked for, else the first */
  let picked = $state<number | null>(null);

  function put(x: { d?: DiscoverDetail; request?: RequestRow | null }, was: RequestRow | null) {
    if (view.kind !== 'ready') return;
    const { data } = view;
    // An answer about the title somebody has left meanwhile.
    const other = (o?: { kind: string; tmdbId: number } | null) => !!o && (o.kind !== data.d.card.kind || o.tmdbId !== data.d.card.tmdbId);
    if (other(x.d?.card) || other(x.request ?? was)) return;
    if (x.request === undefined) return void (view = { kind: 'ready', data: { ...data, d: x.d ?? data.d } });
    const all = [...(x.request ? [x.request] : []), ...data.all.filter((r) => r.id !== (x.request?.id ?? was?.id))];
    // What was done to the request of another season leaves the one the page is about.
    const request = was && data.request && was.id !== data.request.id ? data.request : x.request;
    view = { kind: 'ready', data: { ...data, d: x.d ?? data.d, request, all } };
    // The last thing that was left to say about a title that is here: its page in the library takes over.
    if (!request && data.itemId && (kind === 'tv' || allThere(data.d))) void load();
  }
  // The page moves with its request, from "Wird gesucht" to the page of the title in the library, without a reload.
  const live = $derived(view.kind === 'ready' && view.data.request ? `${view.data.request.id} ${view.data.request.state}` : '');
  $effect(() => {
    if (!live) return;
    const was = at;
    const data = () => (view.kind === 'ready' ? view.data : null);
    const f = untrack(() =>
      followRequest({
        id: live.split(' ')[0],
        now: () => data()?.request ?? null,
        itemId: () => data()?.itemId ?? '',
        find: async (r) => r.itemId ?? (await itemOf(card!)),
        show: (r, itemId) => void moved(r, itemId, was),
        gone: () => left(was)
      })
    );
    return f.stop;
  });
  /** Taken back or deleted in another window: the page lets go of it at once and reads again what may be asked for now. */
  function left(was: string) {
    if (was !== at || view.kind !== 'ready' || !view.data.request) return;
    const { data } = view;
    const id = data.request!.id;
    view = { kind: 'ready', data: { ...data, d: { ...data.d, request: null }, request: null, all: data.all.filter((r) => r.id !== id) } };
    void load();
  }
  const fetched: RequestStateName[] = ['processing', 'partially_available', 'available'];
  async function moved(r: RequestRow, itemId: string, was: string) {
    // Fulfilled, or of a series the first part: the page of the library takes over.
    const here = view.kind === 'ready' && (r.state !== view.data.request?.state || itemId !== view.data.itemId) && fetched.includes(r.state);
    const d = here ? await v1.discoverDetail(kind, id).catch(() => null) : null;
    if (was !== at || view.kind !== 'ready' || (d && view.data.request?.id !== r.id)) return;
    if (here && itemId && (kind === 'tv' || (!isOpenRequest(r) && (!d || allThere(d))))) return over(libraryPage(itemId, r.seasons[0]?.season));
    view = { kind: 'ready', data: { ...view.data, request: r, all: view.data.all.map((x) => (x.id === r.id ? r : x)), itemId, d: d ?? view.data.d } };
  }
  function seasonMenu(b: HTMLElement, data: Data | null, open: number) {
    if (!data) return;
    const { d, all } = data;
    const rows = seasonPicks(d).map((s) => {
      const word = s.mark === 'have' ? t('da') : seasonMark(d, pickRequest(all.filter((r) => covers(r, s.number)), d.card), s.number);
      return { n: isOpen(s) ? ('plus' as const) : undefined, label: seasonName(s.number), dev: word, on: s.number === open, pick: () => void (picked = s.number) };
    });
    openMenu(b, { title: t('Staffel wählen'), rows });
  }
</script>

<svelte:head><title>{card?.title ?? t('Anfragen')} · Swiftly</title></svelte:head>

{#if view.kind === 'ready'}
  {@const { d, rights, request: r, all, itemId } = view.data}
  {@const c = d.card}
  {@const state = r?.state ?? d.request?.state ?? null}
  {@const list = kind === 'tv' ? seasonPicks(d) : []}
  {@const count = list.filter((s) => s.number > 0).length}
  {@const open = list.some((s) => s.number > 0 && isOpen(s))}
  {@const st = state ? stateLabel({ state, progress: r?.progress, error: r?.error }) : null}
  {@const twice = saysItself(state, r, rights.manage)}
  {@const facts = [
    c.rating ? { n: 'star' as const, text: ratingText(c.rating) } : null,
    d.certification ? { text: ageText(d.certification) } : null,
    twice ? null : st ? { dot: TONES[st.tone], text: st.text } : d.inLibrary ? { dot: TONES.run, text: d.only4k ? t('nur in 4K da') : kind === 'tv' && open ? t('Teilweise da') : t('Auf deinem Server') } : { n: 'plus' as const, text: t('Nicht auf deinem Server') }
  ].filter((x) => x !== null)}
  {@const said = !!r && requestWords(r, session.user).length > 0}
  {@const asked = r?.seasons.map((s) => s.season).sort((a, b) => a - b)[0]}
  {@const season = list.find((s) => s.number === (picked ?? asked)) ?? list.find((s) => s.number > 0) ?? list[0]}
  {@const crew = kind === 'movie' && directors.length > 0}
  {#snippet words()}
    {#if crew}{t('Regie')} <b>{directors.join(', ')}</b>{#if said}<br />{/if}{/if}
    {#if r}<AskedBy request={r} />{/if}
  {/snippet}
  <TitlePage name={c.title} meta={outsideLine(kind, c.year, d, count)} picture={null} {wide} tint={tone ?? (top ? null : hueOf(c.tmdbId))} {facts} text={c.overview ?? ''} credit={crew || said ? words : undefined} tight={kind === 'movie'}>
    {#snippet act()}<Asking {d} {rights} request={r} {itemId} from={season?.number} {put} reload={() => load()} />{/snippet}

    {#if kind === 'tv'}
      {@const own = season && pickRequest(all.filter((x) => covers(x, season.number)), c)}
      {@const apart = !!season && season.mark !== 'have' && !!r && !covers(r, season.number)}
      {#snippet deed()}<Asking {d} {rights} request={own ?? null} season={season.number} {put} reload={() => load()} />{/snippet}
      {#snippet episodes()}<SeasonAway tmdbId={c.tmdbId} season={season.number} act={apart ? deed : undefined} />{/snippet}
      {#snippet likes()}<div class="pgrid">{@render alike()}</div>{/snippet}
      <SeriesTabs label={c.title} season={season ? seasonName(season.number) : ''} seasons={list.length > 1 ? (b) => seasonMenu(b, view.kind === 'ready' ? view.data : null, season.number) : undefined} {cast} {tab} change={(v) => (tab = v)} eps={episodes} similar={similar.length ? likes : undefined} />
    {:else}
      {#if cast.length}<Rail title={t('Besetzung')} shape="folks"><People people={cast} /></Rail>{/if}
      {#if similar.length}<Rail title={t('Ähnliche Titel')}>{@render alike()}</Rail>{/if}
    {/if}
  </TitlePage>
{:else if view.kind === 'off'}
  <div class="mid"><State n="requests" title={t('Anfragen sind aus')} text={t('Ein Verwalter kann sie einschalten.')} /></div>
{:else}
  <StateView state={view} retry={() => load()}>
    {#snippet skeleton()}
      <div class="load"><span class="s-sk s-c n1"></span><span class="s-sk s-c n2"></span><span class="s-sk s-c n3"></span><span class="s-sk s-c n4"></span><span class="s-sk s-c n4"></span></div>
    {/snippet}
  </StateView>
{/if}

{#snippet alike()}{#each similar as x (`${x.kind}${x.tmdbId}`)}<OutTile title={x} here={x.inLibrary} request={x.request} />{/each}{/snippet}

<style>
  .mid {
    display: grid;
    min-height: 100dvh;
    place-content: center;
  }

  .load {
    padding: calc((100vw - var(--size-sidebar)) * 0.174) var(--page-x) 0;
  }

  .n1 {
    width: var(--p-300);
    max-width: 80%;
    height: var(--p-30);
  }

  .n2 {
    width: var(--p-200);
    height: var(--p-12);
    margin-top: var(--p-10);
  }

  .n3 {
    --r: var(--r-l);

    width: var(--p-350);
    max-width: 100%;
    height: var(--p-52);
    margin: var(--p-32) 0 var(--p-28);
  }

  .n4 {
    width: var(--p-560);
    max-width: 100%;
    height: var(--p-12);
    margin-top: var(--p-10);
  }

  @media (max-width: 759px) {
    .load {
      padding-top: var(--p-262);
    }

    .n3 {
      width: 100%;
    }
  }
</style>
