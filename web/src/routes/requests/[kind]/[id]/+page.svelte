<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { page } from '$app/state';
  import { posterUrl, v1 } from '#lib/api/client';
  import { errorText } from '#lib/api/error-text';
  import { requestsApi } from '#lib/api/requests';
  import type { DiscoverCard, DiscoverDetail, RequestRights, RequestRow, RequestStateName } from '#lib/api/types';
  import { ageText, castRail, ratingText } from '#lib/detail-rules';
  import { queryParam } from '#lib/format';
  import { t } from '#lib/i18n';
  import { tonesOf } from '#lib/image-tone';
  import { tmdbOf } from '#lib/issues';
  import { outsideCast, outsideLine } from '#lib/outside-person';
  import { ask } from '#lib/parts/ask';
  import Btn from '#lib/parts/Btn.svelte';
  import { openMenu } from '#lib/parts/menu';
  import type { MenuRow } from '#lib/parts/Menu.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';
  import Tabs from '#lib/parts/Tabs.svelte';
  import { toast } from '#lib/parts/toast';
  import { askNow, allThere, askError, canWithdraw, declineNote, episodesText, foundNothing, hueOf, isPast, keepNote, keptText, markOf, pickRequest, seasonName, seasonPicks, sendNote, TONES } from '#lib/requests';
  import { features } from '#lib/state/features.svelte';
  import { loading, remember, settle, type Load } from '#lib/state/load';
  import { followRequest } from '#lib/state/request-live';
  import { requestsFlag } from '#lib/state/requests.svelte';
  import { session } from '#lib/state/session.svelte';
  import People from '#lib/title/People.svelte';
  import TitlePage from '#lib/title/TitlePage.svelte';
  import { plain, stands } from '#lib/state/ground.svelte';
  import ApproveSheet from '#lib/ui/ApproveSheet.svelte';
  import DeclineSheet from '#lib/ui/DeclineSheet.svelte';
  import DeleteRequestSheet from '#lib/ui/DeleteRequestSheet.svelte';
  import EditRequestSheet from '#lib/ui/EditRequestSheet.svelte';
  import OutTile from '#lib/ui/OutTile.svelte';
  import Rail from '#lib/ui/Rail.svelte';
  import RequestSheet from '#lib/ui/RequestSheet.svelte';
  import StateView from '#lib/ui/StateView.svelte';

  // A title that is not on the server: what it is, where its request stands, and what this person may do about it.
  type Data = { d: DiscoverDetail; rights: RequestRights; request: RequestRow | null; /** its page here, once a part of it is on the server */ itemId: string };
  let view = $state<Load<Data> | { kind: 'off' }>(loading);
  // Until the title is there the colour one comes from stays; then the page of the title says its own.
  stands(() => (view.kind === 'loading' || view.kind === 'ready' ? undefined : plain));
  let sheet = $state<'' | 'ask' | 'edit' | 'with' | 'decline' | 'delete'>('');
  let busy = $state(false);

  const kind = $derived(page.params.kind === 'tv' ? ('tv' as const) : ('movie' as const));
  const id = $derived(Number(page.params.id));
  const at = $derived(`${kind}${id}`);
  const isAdmin = $derived(session.user?.isAdmin === true);

  /** The page of a title the server has. The list of a search carries no TMDB numbers, so the few that fit by name are looked at. */
  async function itemOf(c: DiscoverCard): Promise<string> {
    const found = await v1.search(c.title).catch(() => null);
    const near = (found?.[c.kind === 'tv' ? 'series' : 'movies'] ?? []).filter((i) => i.title === c.title || i.year === c.year).slice(0, 5);
    const full = await Promise.all(near.map((i) => v1.item(i.id).catch(() => null)));
    return full.find((i) => i && tmdbOf(i.providerIds) === c.tmdbId)?.id ?? '';
  }
  async function fetchAll(): Promise<Data | 'off'> {
    await requestsFlag.refresh();
    if (!requestsFlag.enabled) return 'off';
    const rights = await v1.rights();
    if (!rights.request) return 'off';
    const [d, all] = await Promise.all([v1.discoverDetail(kind, id), v1.requests(false)]);
    const named = queryParam(page.url, 'r') || d.request?.id || '';
    let request = pickRequest(all, { kind, tmdbId: id }, named);
    if (named && request?.id !== named) request = (await v1.oneRequest(named).catch(() => null)) ?? request;
    if (isPast(request, d)) request = null;
    const itemId = request?.itemId ?? (d.inLibrary ? await itemOf(d.card) : '');
    return { d, rights, request, itemId };
  }
  /** The title is here: this page becomes its page in the library, in the same place of the history. */
  async function over(itemId: string) {
    const was = at;
    // A film is there at once, without the bare page that waits for it.
    const item = kind === 'movie' ? await v1.item(itemId).catch(() => null) : null;
    if (item) remember(`item:${itemId}`, { kind: 'ready', data: { item, seasons: [], target: null, episodes: [] } });
    if (was === at) await goto(resolve('/item/[id]', { id: itemId }), { replace: true });
  }
  async function load() {
    const was = at;
    view = loading;
    const r = await settle(fetchAll);
    if (was !== at) return;
    if (r.kind !== 'ready') view = r;
    else if (r.data === 'off') view = { kind: 'off' };
    else if (r.data.itemId && allThere(r.data.d)) await over(r.data.itemId);
    else view = { kind: 'ready', data: r.data };
  }
  $effect(() => {
    void at;
    sheet = '';
    void load();
  });
  $effect(() => {
    if (isAdmin) void features.refresh();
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
  // Who asked: one's own name, and for an admin everybody's.
  let names = $state<Record<string, string>>({});
  $effect(() => {
    if (!isAdmin) return;
    void import('#lib/api/admin').then(({ admin }) => admin.users()).then((l) => (names = Object.fromEntries(l.map((p) => [p.id, p.name]))), () => {});
  });

  let tab = $state<'seasons' | 'cast' | 'similar'>('seasons');

  const put = (request: RequestRow | null) => {
    if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, request } };
  };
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
        show: (r, itemId) => void moved(r, itemId, was)
      })
    );
    return f.stop;
  });
  async function moved(r: RequestRow, itemId: string, was: string) {
    // Fulfilled: the page of the library takes over. A series that is here in part stays, the rest can still be asked for.
    const here = view.kind === 'ready' && (r.state !== view.data.request?.state || itemId !== view.data.itemId) && fetched.includes(r.state);
    const d = here ? await v1.discoverDetail(kind, id).catch(() => null) : null;
    if (was !== at || view.kind !== 'ready' || (d && view.data.request?.id !== r.id)) return;
    if (here && itemId && (d ? allThere(d) : kind === 'movie')) return over(itemId);
    view = { kind: 'ready', data: { ...view.data, request: r, itemId, d: d ?? view.data.d } };
  }
  /** The seasons say where they stand: after a request the server is asked again, behind the page. */
  async function took(request: RequestRow | null, word: string) {
    const was = at;
    put(request);
    // A line said while the sheet is still open would leave with it.
    await tick();
    toast(word);
    const d = await v1.discoverDetail(kind, id).catch(() => null);
    if (d && was === at && view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, d } };
  }
  async function doing(run: () => Promise<RequestRow | null>, word: string) {
    if (busy) return;
    busy = true;
    try {
      await took(await run(), word);
    } catch (e) {
      toast(errorText(e), 'warn');
    } finally {
      busy = false;
    }
  }
  function wish() {
    if (view.kind !== 'ready' || busy) return;
    const { rights, d } = view.data;
    // A film with nothing to choose or to know is asked for right away.
    if (kind === 'tv' || d.waitsForService || rights.request4k || rights.manage) return void (sheet = 'ask');
    busy = true;
    v1.request(d.card.kind, d.card.tmdbId)
      .then((r) => took(r, t('Angefragt')), (e) => toast(askError(e), 'warn'))
      .finally(() => (busy = false));
  }
  async function withdraw(r: RequestRow) {
    if (await ask(t('Anfrage zurückziehen?'), t('Zurückziehen'))) await doing(() => v1.withdraw(r.id).then(() => null), t('Anfrage gelöscht'));
  }
  const fetched: RequestStateName[] = ['processing', 'partially_available', 'available'];
  async function remove(r: RequestRow) {
    // With the files: only an admin, only with the hidden feature on, only where there can be files.
    if (isAdmin && features.on('wish-cleanup') && fetched.includes(r.state)) return void (sheet = 'delete');
    if (await ask(t('Anfrage löschen?'), t('Löschen'), { text: fetched.includes(r.state) ? t('Dateien bleiben liegen') : undefined })) await doing(() => v1.withdraw(r.id).then(() => null), t('Anfrage gelöscht'));
  }
  async function keep(c: DiscoverCard, on: boolean) {
    if (busy || view.kind !== 'ready') return;
    busy = true;
    try {
      const data = view.data;
      const r = on ? await requestsApi.watchAdd(c.kind, c.tmdbId) : (await requestsApi.watchRemove(c.kind, c.tmdbId), null);
      view = { kind: 'ready', data: { ...data, d: { ...data.d, onWatchlist: on }, request: r?.auto.request ?? data.request } };
      // Plain saved needs no word: the button shows it.
      if (r && keepNote(r.auto.result) !== 'saved') toast(keptText(keepNote(r.auto.result)));
    } catch (e) {
      toast(askError(e), 'warn');
    } finally {
      busy = false;
    }
  }
  function more(b: HTMLElement, r: RequestRow, manage: boolean, mine: boolean) {
    const rows: (MenuRow | false)[] = [
      r.state === 'pending' && { n: 'pencil', label: t('Bearbeiten'), pick: () => (sheet = 'edit') },
      manage && mine && canWithdraw(r) && { n: 'ccw', label: t('Zurückziehen'), pick: () => void withdraw(r) },
      manage && !(mine && canWithdraw(r)) && { n: 'trash', label: t('Löschen …'), warn: true, pick: () => void remove(r) }
    ];
    openMenu(b, { title: r.title, rows: rows.filter((x): x is MenuRow => !!x) });
  }
</script>

<svelte:head><title>{card?.title ?? t('Anfragen')} · Swiftly</title></svelte:head>

{#snippet column(n: 'plus' | 'sliders' | 'close' | 'ccw' | 'play' | 'bookmarkO' | 'bookmarkF', word: string, run: () => void, on?: boolean)}
  <button type="button" class="s-col-btn s-press" aria-pressed={on} disabled={busy} onclick={run}><Sign {n} /><span>{word}</span></button>
{/snippet}

{#if view.kind === 'ready'}
  {@const { d, rights, request: r, itemId } = view.data}
  {@const c = d.card}
  {@const manage = rights.manage}
  {@const mine = !!r && r.userId === session.user?.id}
  {@const state = r?.state ?? d.request?.state ?? null}
  {@const list = kind === 'tv' ? seasonPicks(d) : []}
  {@const count = list.filter((s) => s.number > 0).length}
  {@const open = list.some((s) => s.number > 0 && s.mark !== 'have' && s.mark !== 'asked')}
  {@const st = state ? markOf({ state, progress: r?.progress, error: r?.error }) : null}
  {@const facts = [
    c.rating ? { n: 'star' as const, text: ratingText(c.rating) } : null,
    d.certification ? { text: ageText(d.certification) } : null,
    st ? { dot: TONES[st.tone], text: st.text } : d.inLibrary ? { dot: TONES.run, text: d.only4k ? t('nur in 4K da') : kind === 'tv' && open ? t('teilweise da') : t('da') } : { n: 'plus' as const, text: t('Nicht auf deinem Server') }
  ].filter((x) => x !== null)}
  {@const by = r ? (mine ? session.user?.name : r.userId && names[r.userId]) : ''}
  {@const asked = r && kind === 'tv' && r.seasons.length ? r.seasons.map((s) => s.season).sort((a, b) => a - b) : []}
  {@const why = r ? (r.state === 'declined' ? declineNote(r) : sendNote(r.error)) : ''}
  {@const dead = state === 'declined' || state === 'failed'}
  {@const kept = d.onWatchlist ?? c.onWatchlist ?? false}
  {@const crew = kind === 'movie' && directors.length > 0}
  {#snippet words()}
    {#if crew}{t('Regie')} <b>{directors.join(', ')}</b>{#if by || asked.length || why}<br />{/if}{/if}
    {#if by}{t('Angefragt von')} <b>{by}</b>{/if}{#if asked.length}{by ? ' · ' : ''}{asked.length === 1 ? seasonName(asked[0]) : t('Staffel {n}', { n: asked.join(', ') })}{/if}{#if why}{#if by || asked.length}<br />{/if}{t('Grund:')} <b>{why}</b>{/if}
  {/snippet}
  <TitlePage name={c.title} meta={outsideLine(kind, c.year, d, count)} picture={null} {wide} tint={tone ?? (top ? null : hueOf(c.tmdbId))} {facts} text={c.overview ?? ''} credit={crew || by || asked.length || why ? words : undefined} tight={kind === 'movie'}>
    {#snippet act()}
      {@const extra = !!r && (manage || (mine && r.state === 'pending'))}
      {#if state === 'pending' && r && manage}
        <Btn full n="tick" {busy} onclick={() => void doing(() => v1.approve(r.id), t('Freigegeben'))}>{t('Freigeben')}</Btn>
      {:else if state === 'failed' && r && manage}
        <Btn full n="reload" {busy} onclick={() => void doing(() => v1.retryRequest(r.id), t('Sucht nochmal'))}>{t('Nochmal versuchen')}</Btn>
      {:else if foundNothing(r) && r && manage}
        <Btn full n="reload" {busy} onclick={() => void doing(() => v1.retryRequest(r.id), t('Sucht nochmal'))}>{t('Erneut suchen')}</Btn>
      {:else if dead}
        <Btn full n="plus" {busy} onclick={wish}>{t('Nochmal anfragen')}</Btn>
      {:else if kind === 'tv' && open && (state === 'partially_available' || state === 'available' || (!state && d.inLibrary))}
        <Btn full n="plus" {busy} onclick={wish}>{t('Weitere Staffeln')}</Btn>
      {:else if state && state !== 'available' && state !== 'partially_available'}
        <div class="s-side-btn s-wait s-c">{state === 'pending' ? t('Wartet auf Freigabe') : r?.progress ? t('Lädt, {part}', { part: `${Math.round(r.progress)} %` }) : foundNothing(r) ? t('Nichts gefunden') : st?.tone === 'wait' ? t('Wartet') : t('Wird gesucht')}{#if r?.progress}<i class="s-done"><i style="transform: scaleX({Math.min(100, r.progress) / 100})"></i></i>{/if}</div>
      {:else if !state && (!d.inLibrary || d.only4k)}
        <Btn full n="plus" {busy} onclick={wish}>{askNow()}</Btn>
      {/if}
      <div class="s-cols">
        {#if itemId}{@render column('play', t('Ansehen'), () => void goto(resolve('/item/[id]', { id: itemId })))}{/if}
        {#if state === 'pending' && r && manage}
          {@render column('sliders', t('Freigeben mit …'), () => (sheet = 'with'))}
          {@render column('close', t('Ablehnen'), () => (sheet = 'decline'))}
        {:else if r && mine && canWithdraw(r) && !manage}
          {@render column('ccw', t('Zurückziehen'), () => void withdraw(r))}
        {:else if !state && !d.inLibrary}
          {@render column(kept ? 'bookmarkF' : 'bookmarkO', kept ? t('Gemerkt') : t('Merken'), () => void keep(c, !kept), kept)}
        {/if}
        {#if kind === 'tv' && open && (state === 'approved' || state === 'processing')}{@render column('plus', t('Weitere Staffeln'), wish)}{/if}
        {#if extra && r}<button type="button" class="s-col-btn s-press" aria-haspopup="menu" onclick={(e) => more(e.currentTarget, r, manage, mine)}><Sign n="dots" /><span>{t('Mehr')}</span></button>{/if}
      </div>
    {/snippet}

    {#if kind === 'tv'}
      {@const tabs = ([list.length > 0 && ['seasons', t('Staffeln')], cast.length > 0 && ['cast', t('Besetzung')], similar.length > 0 && ['similar', t('Ähnliches')]] as (false | ['seasons' | 'cast' | 'similar', string])[]).filter((x) => x !== false)}
      {@const shown = tabs.some(([v]) => v === tab) ? tab : tabs[0]?.[0]}
      {#if tabs.length}<Tabs list={tabs} value={shown ?? 'seasons'} change={(v) => (tab = v)} label={c.title} />{/if}
      {#if shown === 'seasons'}
        <div role="tabpanel" aria-label={t('Staffeln')}><ul class="seasons">
          {#each list as s (s.number)}
            <li><span><b>{seasonName(s.number)}</b><small>{episodesText(s.episodes)}</small></span>{#if s.mark}<small>{s.mark === 'have' ? t('Da') : s.mark === 'asked' ? t('Angefragt') : t('{n} von {total} da', { n: s.have, total: s.episodes })}</small>{/if}</li>
          {/each}
        </ul></div>
      {:else if shown === 'cast'}
        <div class="folks" role="tabpanel" aria-label={t('Besetzung')}><People people={cast} /></div>
      {:else if shown === 'similar'}
        <div class="pgrid" role="tabpanel">{@render alike()}</div>
      {/if}
    {:else}
      {#if cast.length}<Rail title={t('Besetzung')} shape="folks"><People people={cast} /></Rail>{/if}
      {#if similar.length}<Rail title={t('Ähnliche Titel')}>{@render alike()}</Rail>{/if}
    {/if}
  </TitlePage>

  {#if sheet === 'ask'}<RequestSheet card={c} detail={d} done={(x) => void took(x, t('Angefragt'))} close={() => (sheet = '')} />{/if}
  {#if r}
    {#if sheet === 'edit'}<EditRequestSheet request={r} detail={d} done={(x) => void took(x, t('Gesichert'))} close={() => (sheet = '')} />{/if}
    {#if sheet === 'with'}<ApproveSheet request={r} detail={d} done={(x) => void took(x, t('Freigegeben'))} close={() => (sheet = '')} />{/if}
    {#if sheet === 'decline'}<DeclineSheet request={r} done={(x, blocked) => void took(x, blocked ? t('Abgelehnt und gesperrt') : t('Abgelehnt'))} close={() => (sheet = '')} />{/if}
    {#if sheet === 'delete'}<DeleteRequestSheet request={r} done={(gone, word) => (gone ? void took(null, word) : void load().then(() => toast(word)))} close={() => (sheet = '')} />{/if}
  {/if}
{:else if view.kind === 'off'}
  <div class="mid"><State n="requests" title={t('Anfragen sind aus')} text={t('Ein Verwalter kann sie einschalten.')} /></div>
{:else}
  <StateView state={view} retry={load}>
    {#snippet skeleton()}
      <div class="load"><span class="s-sk s-c n1"></span><span class="s-sk s-c n2"></span><span class="s-sk s-c n3"></span><span class="s-sk s-c n4"></span><span class="s-sk s-c n4"></span></div>
    {/snippet}
  </StateView>
{/if}

{#snippet alike()}{#each similar as x (`${x.kind}${x.tmdbId}`)}<OutTile title={x} here={x.inLibrary} request={x.request} />{/each}{/snippet}

<style>
  .seasons {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, var(--p-334)));
    gap: 0 var(--p-32);
    margin: var(--p-14) 0 0;
    padding: 0;
    list-style: none;
  }

  .seasons li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--p-12);
    min-height: var(--p-56);
    font-size: var(--p-15);
    line-height: var(--p-18);
  }

  .seasons b {
    display: block;
    font-weight: 600;
    letter-spacing: 0.14px;
  }

  .seasons small {
    font-size: var(--p-13);
    line-height: var(--p-16);
    color: var(--color-text-tertiary);
  }

  .seasons b + small {
    display: block;
    margin-top: var(--p-4);
  }

  /* like the cast of a series that is here */
  .folks {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(var(--p-88), 1fr));
    gap: var(--p-28) var(--p-12);
    margin-top: var(--p-28);
  }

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
    .seasons {
      grid-template-columns: 1fr;
    }

    .folks {
      grid-template-columns: repeat(3, 1fr);
      justify-items: center;
    }

    .load {
      padding-top: var(--p-262);
    }

    .n3 {
      width: 100%;
    }
  }
</style>
