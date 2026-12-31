<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { v1 } from '#lib/api/client';
  import { requestsApi } from '#lib/api/requests';
  import type { DiscoverCard, RequestRow } from '#lib/api/types';
  import { t } from '#lib/i18n';
  import { openMenu } from '#lib/parts/menu';
  import State from '#lib/parts/State.svelte';
  import { toast } from '#lib/parts/toast';
  import { askNow, askError, canKeep, isKept, isWaiting, keepNote, keptKey, keptText, type KeptMap } from '#lib/requests';
  import { keepShown, loading, recall, remember, settle, type Load } from '#lib/state/load';
  import { follow, isTold, onItsWay, place } from '#lib/state/request-live';
  import { askedRows, manyPeople } from '#lib/request-cards';
  import { requestsFlag } from '#lib/state/requests.svelte';
  import { session } from '#lib/state/session.svelte';
  import { Found } from '#lib/state/found.svelte';
  import DiscoverRows from '#lib/ui/DiscoverRows.svelte';
  import AskedCard from '#lib/ui/AskedCard.svelte';
  import Rail from '#lib/ui/Rail.svelte';
  import RequestSheet from '#lib/ui/RequestSheet.svelte';
  import StateView from '#lib/ui/StateView.svelte';

  // Requests of films and series: what waits for a manager, what was asked for last, and what there is to ask for.
  type Data = { manage: boolean; waiting: RequestRow[]; latest: RequestRow[] };
  // `off`: the admin has not set requests up, or this person may not request. Not an error.
  let view = $state<Load<Data> | { kind: 'off' }>(recall<Data>('requests') ?? loading);

  const found = new Found();
  /** Requests taken back while the page is open. */
  let gone = $state<string[]>([]);
  /** Requests that changed while the page is open, newer than the rows below. */
  let news = $state<Record<string, RequestRow>>({});
  $effect(() => () => found.stop());

  async function fetchAll(): Promise<Data | 'off'> {
    await requestsFlag.refresh();
    if (!requestsFlag.enabled) return 'off';
    const rights = await v1.rights();
    if (!rights.request) return 'off';
    // The catalogue is an outside service (TMDB): the requests never wait for it.
    void found.load(requestsFlag.rows);
    const [mine, all, open] = await Promise.all([v1.requests(true), rights.manage ? v1.requests(false).catch(() => [] as RequestRow[]) : [], rights.manage ? v1.waiting().catch(() => [] as RequestRow[]) : []]);
    const waiting = open.length ? open : all.filter(isWaiting);
    const rest = [...new Map([...mine, ...all].map((r) => [r.id, r])).values()].filter((r) => !waiting.some((w) => w.id === r.id));
    return {
      manage: rights.manage,
      waiting,
      latest: rest.sort((a, b) => b.createdAt - a.createdAt)
    };
  }
  async function load() {
    const r = await settle(fetchAll);
    if (r.kind === 'ready' && r.data === 'off') return void (view = { kind: 'off' });
    const next = r as Load<Data>;
    remember('requests', next);
    view = view.kind === 'off' ? next : keepShown(view, next);
  }
  function again() {
    view = loading;
    void load();
  }
  $effect(() => void load());
  const asked = $derived(view.kind === 'ready' ? askedRows(view.data.waiting, view.data.latest) : null);
  const names = $derived(view.kind === 'ready' && manyPeople([...view.data.waiting, ...view.data.latest], session.user?.id));
  // The rows of requests move by themselves: a percent, a state, a request somebody made just now.
  const ready = $derived(view.kind === 'ready');
  const put = (l: RequestRow[], told = false) => {
    if (view.kind !== 'ready') return;
    const was = new Map([...view.data.waiting, ...view.data.latest].map((r) => [r.id, r.state]));
    const moved = l.filter((r) => (was.has(r.id) ? was.get(r.id) !== r.state : told));
    news = { ...news, ...Object.fromEntries(l.filter((r) => moved.includes(r) || news[r.id]).map((r) => [r.id, r])) };
    // One is through: the rows say themselves what is here now.
    if (moved.some((r) => !onItsWay(r))) void found.load(requestsFlag.rows);
    const who = { id: session.user?.id, manage: view.data.manage };
    view = { kind: 'ready', data: l.reduce((d, r) => place(d, r, who), view.data) };
  };
  $effect(() => {
    if (!ready) return;
    const all = () => (view.kind === 'ready' ? [...view.data.waiting, ...view.data.latest] : []);
    return untrack(() =>
      follow({
        look: async () => put(await v1.requests(!(view.kind === 'ready' && view.data.manage))),
        needs: () => (all().some(onItsWay) ? 'news' : 'off'),
        told: (r) => put([r], true),
        gone: (id) => {
          gone = [...gone, id];
          if (view.kind !== 'ready') return;
          const rest = (l: RequestRow[]) => l.filter((r) => r.id !== id);
          view = { kind: 'ready', data: { ...view.data, waiting: rest(view.data.waiting), latest: rest(view.data.latest) } };
        },
        tells: () => all().every((r) => isTold(r.id))
      })
    ).stop;
  });

  // Right click on a title nobody asked for: ask at once, or keep it for later.
  let kept = $state<KeptMap>({});
  let asking = $state<DiscoverCard | null>(null);
  function menu(el: HTMLElement, c: DiscoverCard) {
    if (!canKeep(c)) return;
    const on = isKept(c, kept);
    openMenu(el, {
      title: c.title,
      rows: [
        { n: 'plus', label: askNow(), pick: () => (asking = c) },
        { n: on ? 'bookmarkF' : 'bookmarkO', label: on ? t('Nicht mehr merken') : t('Merken'), pick: () => void keep(c, !on) }
      ]
    });
  }
  async function keep(c: DiscoverCard, on: boolean) {
    try {
      if (!on) {
        await requestsApi.watchRemove(c.kind, c.tmdbId);
        kept[keptKey(c)] = null;
        return;
      }
      const r = await requestsApi.watchAdd(c.kind, c.tmdbId);
      kept[keptKey(c)] = keepNote(r.auto.result);
      toast(keptText(keepNote(r.auto.result)), 'bookmarkF');
      if (r.auto.request) void load();
    } catch (e) {
      toast(askError(e), 'warn');
    }
  }
</script>

{#if asking}<RequestSheet card={asking} done={() => void tick().then(() => (toast(t('Angefragt')), load()))} late={() => void load()} close={() => (asking = null)} />{/if}

{#if view.kind === 'ready'}
  {@const d = view.data}
  {@const none = d.waiting.length === 0 && d.latest.length === 0}
  <div class="rows">
    {#if none}<div class="none s-page"><State n="requests" title={t('Noch keine Anfragen')} /></div>{/if}
    {#if asked?.waiting.length}<Rail title={t('Wartet auf dich')} shape="land">{#each asked.waiting as card (card.key)}<AskedCard {card} {names} />{/each}</Rail>{/if}
    {#if asked?.latest.length}<Rail title={t('Zuletzt angefragt')} shape="land">{#each asked.latest as card (card.key)}<AskedCard {card} {names} />{/each}</Rail>{/if}
    <DiscoverRows {found} asked={[...d.waiting, ...d.latest]} {gone} {news} {menu} />
  </div>
{:else if view.kind === 'off'}
  <div class="mid s-page"><State n="requests" title={t('Anfragen sind aus')} text={t('Ein Verwalter kann sie einschalten.')} /></div>
{:else}
  <StateView state={view} retry={again}>
    {#snippet skeleton()}
      <div class="rows">
        {#each [0, 1] as i (i)}
          <section class="rail">
            <span class="s-sk s-c hd"></span>
            <div class="track" class:land={!i}>
              {#each [0, 1, 2, 3, 4, 5, 6, 7, 8, 9] as n (n)}{#if i}<span class="tile"><span class="pic s-c s-sk"></span><span class="s-sk s-c l1"></span><span class="s-sk s-c l2"></span></span>{:else}<span class="s-sk s-c cd"></span>{/if}{/each}
            </div>
          </section>
        {/each}
      </div>
    {/snippet}
  </StateView>
{/if}

<style>
  .rows > :global(.rail + .rail),
  .none + :global(.rail) {
    margin-top: var(--p-36);
  }

  .mid {
    display: grid;
    min-height: calc(100dvh - var(--p-240));
    place-content: center;
  }

  .hd {
    width: var(--p-180);
    height: var(--p-20);
  }

  /* as high as a card: its picture and the edge around it */
  .cd {
    --r: var(--r-l);

    height: calc(var(--p-88) * 1.5 + 2 * var(--p-8));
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
</style>
