<script lang="ts">
  import { untrack } from 'svelte';
  import { page } from '$app/state';
  import { afterNavigate, goto } from '$app/navigation';
  import FixTitle from '#lib/ui/FixTitle.svelte';
  import EpisodeBatch from '#lib/ui/EpisodeBatch.svelte';
  import SubtitleSearch from '#lib/ui/SubtitleSearch.svelte';
  import ReportIssueSheet from '#lib/ui/ReportIssueSheet.svelte';
  import { issueRights } from '#lib/state/issues.svelte';
  import { tmdbOf } from '#lib/issues';
  import { session } from '#lib/state/session.svelte';
  import { resolve } from '$app/paths';
  import { placeFile, placeRunMs, resumeMs } from '#lib/player/logic';
  import { infoLine, ageText, castRail, heroPicture, ratingText, uniqueById, type CastEntry } from '#lib/detail-rules';
  import Rail from '#lib/ui/Rail.svelte';
  import Tile from '#lib/ui/Tile.svelte';
  import ExtraTile from '#lib/ui/ExtraTile.svelte';
  import { versionDetail, versionLabel } from '#lib/extras-rules';
  import StateView from '#lib/ui/StateView.svelte';
  import { v1 } from '#lib/api/client';
  import { everyPage } from '#lib/api/every-page';
  import type { Extra, Item, Person } from '#lib/api/types';
  import { loading, recall, remember, keepShown, type Load } from '#lib/state/load';
  import { progress, queryParam } from '#lib/format';
  import { section } from '#lib/state/section.svelte';
  import { episodeCode } from '#lib/home-rules';
  import TitlePage from '#lib/title/TitlePage.svelte';
  import { plain, stands } from '#lib/state/ground.svelte';
  import Episodes from '#lib/title/Episodes.svelte';
  import People from '#lib/title/People.svelte';
  import FileRows from '#lib/title/FileRows.svelte';
  import Btn from '#lib/parts/Btn.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';
  import SeriesTabs, { type SeriesTab } from '#lib/title/SeriesTabs.svelte';
  import SeasonAway from '#lib/title/SeasonAway.svelte';
  import Asking from '#lib/title/Asking.svelte';
  import { Elsewhere } from '#lib/title/elsewhere.svelte';
  import RequestSheet from '#lib/ui/RequestSheet.svelte';
  import { isOpen, restComes, seasonMark, seasonName as outsideName, seasonPicks, seasonRow } from '#lib/requests';
  import type { MenuRow } from '#lib/parts/Menu.svelte';
  import { hold } from '#lib/parts/hold';
  import { openMenu } from '#lib/parts/menu';
  import { toast } from '#lib/parts/toast';
  import { addToPlaylist } from '#lib/title-menu';
  import { deviceMenu } from '#lib/device-menu';
  import { remote } from '#lib/state/remote.svelte';
  import { features } from '#lib/state/features.svelte';
  import { news } from '#lib/state/library-news.svelte';
  import DeleteSheet from '#lib/title/DeleteSheet.svelte';
  import { removalOf, type Removal } from '#lib/title/removal.svelte';
  import { marks } from '#lib/state/marks.svelte';
  import { answer, taken } from '#lib/state/visit.svelte';
  import { askBelow, below, itemPage, knownBelow, type Detail } from '#lib/title/detail';
  import { t } from '#lib/i18n';

  // An address without a page of its own draws nothing: until the change it stays the loading page.
  const shown = (s: Load<Detail> | undefined) => (s?.kind === 'ready' && s.data.to ? undefined : s);
  let view = $state<Load<Detail>>(recall<Detail>(`item:${page.params.id}`) ?? shown(taken(itemPage, page.params.id ?? '')) ?? loading);
  // Until the title is there the colour one comes from stays; then the page of the title says its own.
  stands(() => (view.kind === 'loading' || view.kind === 'ready' ? undefined : plain));
  // Which user-data change is being saved.
  let saving = $state<'none' | 'favorite' | 'played'>('none');

  const id = $derived(page.params.id ?? '');
  // Administrators fix a title by hand: match again, edit, choose a picture.
  let fix = $state<'' | 'identify' | 'edit' | 'image' | 'refresh'>('');
  // Several episodes of the open season, changed together.
  let selecting = $state(false);
  let picked = $state<string[]>([]);
  let batch = $state(false);
  const togglePick = (eid: string) => (picked = picked.includes(eid) ? picked.filter((x) => x !== eid) : [...picked, eid]);
  const stopSelecting = () => ((selecting = false), (picked = []));
  $effect(() => {
    void seasonId;
    untrack(() => (picked = []));
  });
  // The subtitle search and the report belong to the title or to one episode of it.
  let findSubs = $state<Item | null>(null);
  let reporting = $state<{ season: number; episode: number } | null>(null);
  $effect(() => {
    void issueRights.load();
  });
  let versionId = $state('');
  const playHref = (target: string, q = '') => `${resolve('/play/[id]', { id: target })}${q}`;

  /** the title the server has answered for since the page opened; until then a page seen before can be behind */
  let fresh = $state('');
  /** the title whose open season no longer moves by itself: chosen, or found with a fresh answer */
  let held = '';
  /** `opened`: the page has just opened and may take what was fetched ahead for it. */
  async function load(opened = false) {
    const i = id;
    const before = recall<Detail>(`item:${i}`);
    view = before ?? shown(taken(itemPage, i)) ?? loading; // seen before: shown at once, refreshed behind it
    const r = await answer(itemPage, i, !opened || !!before);
    if (i !== id) return;
    if (r.kind === 'ready' && r.data.to) return void goto(r.data.to, { replace: true });
    if (news.has(i)) return;
    // Seasons and episodes that are no longer there leave the other pages, too.
    if (view.kind === 'ready' && r.kind === 'ready') {
      const there = new Set([...r.data.seasons, ...r.data.episodes].map((x) => x.id));
      news.drop([...view.data.seasons, ...view.data.episodes].map((x) => x.id).filter((x) => !there.has(x)));
    }
    remember(`item:${i}`, r);
    view = keepShown(view, r);
    if (r.kind === 'ready') fresh = i;
  }
  $effect(() => {
    id;
    versionId = '';
    fresh = held = '';
    void load(true);
  });

  async function toggle(what: 'favorite' | 'played') {
    if (view.kind !== 'ready' || saving !== 'none') return;
    const it = view.data.item;
    const ud = marks.of(it);
    saving = what;
    try {
      await marks.set(it.id, what === 'favorite' ? { isFavorite: !ud?.isFavorite } : { played: !ud?.played });
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    } finally {
      saving = 'none';
    }
  }
  // "Gesehen" on an episode moves the series on (next episode, open seasons): the page asks again, without a flash.
  let known = marks.rev;
  $effect(() => {
    if (marks.rev === known) return;
    known = marks.rev;
    if (view.kind === 'ready' && view.data.item.kind === 'series') void load();
  });

  // Deleting with the files. The window stands on its own: the title may leave the page behind it before the answer is here.
  let removal = $state.raw<Removal | null>(null);
  let removing = $state(false);
  $effect(() => {
    if (session.user?.isAdmin) void features.known();
  });
  // Asked with the page, not with its menu: what comes later waits for the next time the menu opens.
  let deletable = $state('');
  const mayDelete = $derived(!!session.user?.isAdmin && features.deleteTitle && view.kind === 'ready' && ['movie', 'series'].includes(view.data.item.kind) ? view.data.item.id : '');
  $effect(() => {
    const of = mayDelete;
    if (of) void v1.deleteOffer(of).catch(() => false).then((yes) => (yes ? (deletable = of) : deletable === of && (deletable = '')));
  });
  function remove(item: Item) {
    removal = removalOf(item);
    removing = true;
  }
  $effect(() => {
    id;
    return () => ((removal = null), (removing = false));
  });
  let asked = 0;
  $effect(() => {
    const n = removal?.rev ?? 0;
    if (n !== asked && n > 0 && !untrack(() => news.has(id))) untrack(() => void load());
    asked = n;
  });
  // Something of this series went on another device.
  let heard = news.rev;
  $effect(() => {
    if (news.rev === heard) return;
    heard = news.rev;
    untrack(() => {
      if (view.kind === 'ready' && !news.has(id) && [...view.data.seasons, ...view.data.episodes].some((x) => news.has(x.id))) void load();
    });
  });
  // The title itself is gone. Whoever deleted it goes back to where they came from, anybody else is told.
  let fromApp = false;
  afterNavigate((n) => void (fromApp ||= n.from !== null && !n.shallow));
  $effect(() => {
    if (!news.has(id) || removing) return;
    untrack(() => {
      const kind = view.kind === 'ready' ? view.data.item.kind : removal?.item.kind;
      view = { kind: 'error', message: '', missing: true };
      if (!removal) return;
      if (fromApp) history.back();
      else void goto(resolve('/library/[kind]', { kind: kind === 'series' ? 'series' : 'movies' }), { replace: true });
    });
  });

  // The side bar lights the area this title belongs to.
  $effect(() => {
    if (view.kind === 'ready') section.kind = view.data.item.kind === 'series' ? 'series' : view.data.item.kind === 'movie' ? 'movies' : '';
  });

  // A series shows its parts as tabs: the season with its episodes first, the people and similar titles beside it.
  let tab = $state<SeriesTab>('eps');
  $effect(() => {
    id;
    tab = 'eps';
  });

  // Cast: loaded after the page, never blocks it; a failure just leaves it out, until the person asks for the page again.
  let tries = $state(0);
  const again = () => ((tries += 1), void load());
  let cast = $state<CastEntry[]>([]);
  let directors = $state<string[]>([]);
  // Each rail below the head has its own loading flag: a skeleton row while it waits, no row at all when it ends up empty.
  let castLoading = $state(true);
  let extrasLoading = $state(true);
  let similarLoading = $state(true);
  $effect(() => {
    const i = id;
    void tries;
    // Here before: the rows stand at once as they were, and are asked for anew behind it.
    const known = knownBelow('people', i);
    const put = (p: Person[]) => {
      directors = p.filter((x) => x.kind.toLowerCase() === 'director').map((x) => x.name);
      cast = castRail(p);
    };
    put(known ?? []);
    castLoading = !known;
    below('people', i).then((p) => i === id && (put(p), (castLoading = false)), () => i === id && (castLoading = false));
  });

  // Extras (trailers, featurettes …) of a movie or series, trailers first; a failure just leaves the row out.
  let extras = $state<Extra[]>([]);
  $effect(() => {
    const i = id;
    void tries;
    const known = knownBelow('extras', i);
    extras = uniqueById(known ?? []);
    extrasLoading = !known;
    below('extras', i).then(
      (r) => i === id && ((extras = uniqueById(r)), (extrasLoading = false)),
      () => i === id && (extrasLoading = false)
    );
  });

  // Similar titles from the server (shared genres, cast, studio, close year; only what this user may see).
  let similar = $state<Item[]>([]);
  // The page sets its state twice while it opens: only another title, or a changed one, asks again.
  const stand = $derived(view.kind === 'ready' ? `${view.data.item.id}:${view.data.item.rev}:${tries}` : '');
  $effect(() => {
    if (!stand) return;
    const it = untrack(() => (view.kind === 'ready' ? view.data.item : null));
    if (!it) return;
    const known = knownBelow('similar', it.id);
    similar = uniqueById(known ?? []);
    similarLoading = !known;
    if (it.kind !== 'movie' && it.kind !== 'series') {
      similarLoading = false;
      return;
    }
    below('similar', it.id).then((r) => it.id === id && ((similar = uniqueById(r)), (similarLoading = false)), () => it.id === id && (similarLoading = false));
  });

  // The collection (box set) of a movie: its other members, oldest first. The detail call names the collections, so a title
  // in none shows no row (no skeleton either); a failure just leaves the row out.
  type Rel = { id: string; title: string; items: Item[] };
  let related = $state<Rel[]>([]);
  let relatedLoading = $state(false);
  $effect(() => {
    if (!stand) return;
    const it = untrack(() => (view.kind === 'ready' ? view.data.item : null));
    if (!it) return;
    const cols = (it.collections ?? []).slice(0, 3);
    const known = cols.length ? knownBelow('sets', it.id) : undefined;
    related = known?.filter((c) => c.items.length) ?? [];
    relatedLoading = cols.length > 0 && !known;
    if (!cols.length) return;
    askBelow('sets', it.id, () => Promise.all(
      cols.map(async (c) => {
        const page = await v1.collectionItems(c.id, { limit: 50 });
        const items = uniqueById(page.items)
          .filter((m) => m.id !== it.id)
          .sort((a, b) => (a.year ?? 9999) - (b.year ?? 9999) || a.sortTitle.localeCompare(b.sortTitle));
        return { id: c.id, title: c.title, items };
      })
    )).then(
      (r) => it.id === id && ((related = r.filter((c) => c.items.length)), (relatedLoading = false)),
      () => it.id === id && (relatedLoading = false)
    );
  });

  // Seasons and episodes (series only).
  type Eps = { kind: 'loading' } | { kind: 'ready'; items: Item[] } | { kind: 'failed' };
  let seasonId = $state('');
  let eps = $state<Eps>({ kind: 'loading' });
  // ?ep=<episode id> (a link to an episode): open its season. The page stays at the top (a forward navigation never lands scrolled down).
  const wantEp = $derived(queryParam(page.url, 'ep'));
  let wantSeason = $state('');
  $effect(() => {
    const e = wantEp;
    wantSeason = '';
    if (e) v1.item(e).then((x) => e === wantEp && x.parentId && (wantSeason = x.parentId), () => {});
  });
  $effect(() => {
    if (view.kind !== 'ready' || !view.data.seasons.length) return;
    if (wantSeason && view.data.seasons.some((s) => s.id === wantSeason)) {
      seasonId = wantSeason;
      wantSeason = '';
      held = id;
    } else if (held !== id || !view.data.seasons.some((s) => s.id === seasonId)) {
      // The season of the episode the big button plays, else the first.
      const next = view.data.target?.episode.parentId;
      seasonId = (view.data.seasons.find((s) => s.id === next) ?? view.data.seasons[0]).id;
      if (fresh === id) held = id;
    }
  });
  // The seasons that are not here stand beside them. They come from the catalogue, after the page, and never hold it up.
  const outside = new Elsewhere(() => void load());
  /** The missing season that is open, by its number; null while one of the own is. */
  let away = $state<number | null>(null);
  // ?s=<number>: the season a request was about.
  const wantNo = $derived(queryParam(page.url, 's'));
  let toOpen = $state<number | null>(null);
  $effect(() => {
    id;
    away = null;
    toOpen = wantNo === '' ? null : Number(wantNo);
  });
  const ownNos = $derived(view.kind === 'ready' ? view.data.seasons.map((s) => s.seasonNumber ?? -1).join() : '');
  const outsideId = $derived(view.kind === 'ready' && view.data.item.kind === 'series' ? (tmdbOf(view.data.item.providerIds) ?? 0) : 0);
  $effect(() => {
    const [of, own] = [outsideId, ownNos ? ownNos.split(',').map(Number) : []];
    untrack(() => outside.open(of, own));
  });
  $effect(() => () => outside.close());
  $effect(() => {
    if (view.kind !== 'ready') return;
    const no = away ?? toOpen;
    const own = no === null ? undefined : view.data.seasons.find((s) => s.seasonNumber === no);
    if (own) openSeason(own.id, null);
    else if (outside.known && away !== null && !outside.missing.some((m) => m.number === away)) away = null;
    else if (toOpen !== null && outside.missing.some((m) => m.number === toOpen)) [away, toOpen] = [toOpen, null];
    else if (away === null && !view.data.seasons.length && outside.missing.length) away = outside.missing[0].number;
  });
  const openSeason = (own: string, no: number | null) => ([seasonId, away, toOpen, held] = [own || seasonId, no, null, id]);
  const ownNo = $derived(view.kind === 'ready' ? view.data.seasons.find((s) => s.id === seasonId)?.seasonNumber : undefined);
  /** Something of the series can still be asked for: a missing season, or the rest of one. */
  const canAsk = $derived(!!outside.known && !outside.known.d.waitsForService && seasonPicks(outside.known.d).some(isOpen));
  let asking = $state(false);
  $effect(() => {
    const s = seasonId;
    if (!s) return;
    // The series request already carried every episode: a season opens without a request.
    const have = view.kind === 'ready' ? view.data.episodes : [];
    if (have.length) {
      eps = { kind: 'ready', items: have.filter((e) => e.parentId === s) };
      return;
    }
    untrack(() => eps.kind === 'ready' && eps.items[0]?.parentId === s) || (eps = { kind: 'loading' });
    everyPage((cursor) => v1.items({ parentId: s, kind: 'episode', limit: 500, cursor }))
      .then((items) => s === seasonId && (eps = { kind: 'ready', items }))
      .catch(() => s === seasonId && (eps = { kind: 'failed' }));
  });

  const seasonName = (s: Item) => (s.seasonNumber !== undefined && s.seasonNumber > 0 ? t('Staffel {n}', { n: s.seasonNumber }) : s.title || t('Extras'));

  const isAdmin = $derived(session.user?.isAdmin === true);
  const alike = $derived(news.still(similar));
  const sets = $derived(related.map((c) => ({ ...c, items: news.still(c.items) })).filter((c) => c.items.length));
  /** Where "Abspielen" goes: the film in the chosen version, or the next episode. */
  const goal = $derived.by(() => {
    if (view.kind !== 'ready') return null;
    const { item, target } = view.data;
    const it = item.kind === 'series' ? (target?.episode ?? null) : item.files.length ? item : null;
    const at = it ? resumeMs(it) : 0;
    return it && { item: it, at, part: at > 0 ? (progress(at, placeRunMs(it)) ?? 0) / 100 : 0, file: item.kind === 'series' ? '' : versionId };
  });
  const goalHref = (fresh = false) => {
    if (!goal) return '';
    const q = [fresh && 'start=0', goal.file && `file=${goal.file}`].filter(Boolean).join('&');
    return playHref(goal.item.id, q && `?${q}`);
  };
  const canReport = $derived(view.kind === 'ready' && issueRights.access.create && !!tmdbOf(view.data.item.providerIds) && (view.data.item.kind === 'movie' || view.data.item.kind === 'series'));

  let playEl: HTMLElement | undefined = $state();
  function versions() {
    if (view.kind !== 'ready' || !playEl) return;
    const { item } = view.data;
    const files = item.files;
    if (item.kind === 'series' || files.length < 2) return;
    openMenu(playEl, { title: t('Fassung wählen'), rows: files.map((f, i) => ({ label: versionLabel(f, i), dev: versionDetail(f), on: f.id === (versionId || placeFile(item)?.id || files[0].id), pick: () => (versionId = f.id) })) });
  }
  function more(b: HTMLElement) {
    if (view.kind !== 'ready') return;
    const { item, seasons, episodes } = view.data;
    const series = item.kind === 'series';
    const main = item.kind === 'movie' || series;
    const rows: (MenuRow | false | null | undefined)[] = [
      goal && goal.at > 0 && { n: 'again', label: series ? t('Folge von vorn abspielen') : t('Von vorn abspielen'), href: goalHref(true) },
      !series && item.files.length > 1 && { n: 'queue', label: t('Fassung wählen'), pick: versions },
      goal && remote.targets.length > 0 && { n: 'cast', label: t('Abspielen auf …'), pick: () => deviceMenu(b, () => goal && { id: goal.item.id, startMs: goal.at, file: goal.file }) },
      (!series || episodes.length > 0) && { n: 'listplus', label: t('Zur Wiedergabeliste'), pick: () => addToPlaylist(series ? episodes.map((e) => e.id) : [item.id]) },
      series && seasons.length > 0 && { n: 'checkC', label: t('Folgen wählen'), pick: () => ((tab = 'eps'), (away = null), (selecting = true)) },
      series && canAsk && { n: 'plus', label: t('Weitere Staffeln'), pick: () => (asking = true) },
      isAdmin && !series && item.files.length > 0 && { n: 'captions', label: t('Untertitel suchen'), pick: () => (findSubs = item) },
      isAdmin && main && { n: 'mag', label: t('Neu zuordnen'), pick: () => (fix = 'identify') },
      isAdmin && main && { n: 'pencil', label: t('Bearbeiten'), pick: () => (fix = 'edit') },
      isAdmin && main && { n: 'image', label: t('Bild wählen'), pick: () => (fix = 'image') },
      isAdmin && main && { n: 'reload', label: t('Metadaten aktualisieren'), pick: () => (fix = 'refresh') },
      canReport && { n: 'report', label: t('Problem melden'), pick: () => (reporting = { season: series ? (seasons.find((x) => x.id === seasonId)?.seasonNumber ?? 0) : 0, episode: 0 }) },
      isAdmin && main && features.deleteTitle && deletable === item.id && { n: 'trash', label: t('Löschen'), warn: true, pick: () => remove(item) }
    ];
    openMenu(b, { title: item.title, rows: rows.filter((r): r is MenuRow => !!r) });
  }
  function episodeMenu(el: HTMLElement, e: Item) {
    const seen = !!marks.of(e)?.played;
    const rows: (MenuRow | false)[] = [
      { n: 'play', label: t('Abspielen'), href: playHref(e.id) },
      { n: seen ? 'close' : 'check', label: seen ? t('Als nicht gesehen') : t('Als gesehen'), pick: () => void marks.set(e.id, { played: !seen }).catch(() => toast(t('Das hat nicht geklappt'), 'warn')) },
      { n: 'listplus', label: t('Zur Wiedergabeliste'), pick: () => addToPlaylist([e.id]) },
      isAdmin && e.files.length > 0 && { n: 'captions', label: t('Untertitel suchen'), pick: () => (findSubs = e) },
      canReport && { n: 'report', label: t('Problem melden'), pick: () => (reporting = { season: e.seasonNumber ?? 0, episode: e.episodeNumber ?? 0 }) }
    ];
    openMenu(el, { title: e.title, rows: rows.filter((r): r is MenuRow => !!r) });
  }
  const manySeasons = $derived(view.kind === 'ready' && view.data.seasons.length + outside.missing.length > 1);
  function seasonMenu(b: HTMLElement) {
    if (view.kind !== 'ready') return;
    const rows = seasonRow(uniqueById(view.data.seasons), outside.missing).map((s): MenuRow => {
      if (!('number' in s)) return { label: seasonName(s), on: away === null && s.id === seasonId, pick: () => openSeason(s.id, null) };
      const word = seasonMark(outside.known!.d, outside.requestOf(s.number), s.number);
      return { n: s.mark === 'asked' ? undefined : 'plus', label: outsideName(s.number), dev: word, on: s.number === away, pick: () => (stopSelecting(), openSeason('', s.number)) };
    });
    openMenu(b, { title: t('Staffel wählen'), rows });
  }
  async function markPicked(played: boolean) {
    const ids = picked;
    stopSelecting();
    const done = await Promise.allSettled(ids.map((x) => marks.set(x, { played })));
    if (done.some((r) => r.status === 'rejected')) toast(t('Das hat nicht geklappt'), 'warn');
  }
</script>

<svelte:head><title>{view.kind === 'ready' ? view.data.item.title : 'Swiftly'} · Swiftly</title></svelte:head>

{#snippet railSkeleton(shape: 'folks' | 'extra' | 'poster')}
  <section class="rail" aria-busy="true">
    <span class="s-sk s-c hd"></span>
    <div class="track {shape}">
      {#each [0, 1, 2, 3, 4, 5, 6, 7, 8, 9] as n (n)}
        {#if shape === 'folks'}<span class="s-sk round"></span>{:else}<span class="pic s-c s-sk" class:land={shape === 'extra'} class:ex={shape === 'extra'}></span>{/if}
      {/each}
    </div>
  </section>
{/snippet}
{#snippet collections()}
  {#each uniqueById(sets) as c (c.id)}
    <Rail title={t('Teil der Sammlung')} sub={c.title} href={resolve('/collection/[id]', { id: c.id })} shape="small">{#each c.items as i (i.id)}<Tile item={i} />{/each}</Rail>
  {/each}
{/snippet}

{#if view.kind === 'ready'}
  {@const item = view.data.item}
  {@const ud = marks.of(item)}
  {@const series = item.kind === 'series'}
  {@const file = item.files.find((f) => f.id === versionId) ?? item.files[0]}
  {@const kind = heroPicture(item.images)}
  {@const facts = [item.communityRating ? { n: 'star' as const, text: ratingText(item.communityRating) } : null, item.officialRating ? { text: ageText(item.officialRating) } : null].filter((x) => x !== null)}
  <TitlePage name={item.title} meta={infoLine(item, { seasons: view.data.seasons.length })} picture={kind && { id: item.id, kind, of: item }} {facts} text={item.overview} credit={directors.length && !series ? credit : undefined} tight={!series}>
    {#snippet act()}
      {#if goal}
        <div bind:this={playEl} use:hold={versions}><Btn full n="play" href={goalHref()} done={goal.part}>{[t('Abspielen'), series ? episodeCode(goal.item) : ''].filter(Boolean).join(' ')}</Btn></div>
      {:else}
        <Btn full n="play" disabled title={t('Dazu gibt es keine Datei.')}>{t('Abspielen')}</Btn>
      {/if}
      <div class="s-cols">
        <button type="button" class="s-col-btn s-press" aria-pressed={!!ud?.isFavorite} aria-busy={saving === 'favorite'} onclick={() => toggle('favorite')}><Sign n={ud?.isFavorite ? 'bookmarkF' : 'bookmarkO'} /><span>{ud?.isFavorite ? t('Gemerkt') : t('Merken')}</span></button>
        <button type="button" class="s-col-btn s-press" aria-pressed={!!ud?.played} aria-busy={saving === 'played'} onclick={() => toggle('played')}><Sign n={ud?.played ? 'checkF' : 'check'} /><span>{t('Gesehen')}</span></button>
        <button type="button" class="s-col-btn s-press" aria-haspopup="menu" onclick={(e) => more(e.currentTarget)}><Sign n="dots" /><span>{t('Mehr')}</span></button>
      </div>
    {/snippet}

    {#if series}
      {@const seasons = view.data.seasons}
      {@const current = seasons.find((s) => s.id === seasonId)}
      {#snippet act(season: number)}
        {@const k = outside.known}
        {#if k}
          <Asking d={k.d} rights={k.rights} request={outside.requestOf(season)} {season} put={(x, was) => outside.put(x, was)} reload={() => outside.refresh()} />
        {/if}
      {/snippet}
      {#snippet likes()}
        {@render collections()}
        <div class="pgrid">{#each uniqueById(alike) as i (i.id)}<Tile item={i} />{/each}</div>
      {/snippet}
      {#snippet clips()}{#each extras as x (x.id)}<ExtraTile extra={x} />{/each}{/snippet}
      {#snippet episodes()}
        {#if away !== null}
          {@const season = away}
          {#snippet deed()}{@render act(season)}{/snippet}
          <SeasonAway tmdbId={outsideId} {season} act={deed} />
        {:else}
          {#if outside.known && ownNo !== undefined && restComes(outside.known.d, outside.requestOf(ownNo), ownNo)}<div class="act">{@render act(ownNo)}</div>{/if}
          {#if eps.kind === 'loading'}
            <div class="wait" aria-busy="true">{#each [0, 1, 2, 3] as n (n)}<span class="s-sk s-c epsk"></span>{/each}</div>
          {:else if eps.kind === 'failed'}
            {#snippet again()}<Btn kind="side" compact n="reload" onclick={() => void load()}>{t('Nochmal versuchen')}</Btn>{/snippet}
            <State n="warn" title={t('Das hat nicht geklappt')} ways={again} alert />
          {:else if !eps.items.length}
            <State n="film" title={t('Noch keine Folgen')} />
          {:else}
            {@const all = eps.items}
            {#if selecting}
              <div class="chbar" role="toolbar" aria-label={t('Folgen wählen')}>
                <b aria-live="polite">{picked.length ? t('{n} gewählt', { n: picked.length }) : t('Folgen wählen')}</b>
                <Btn kind="word" onclick={() => (picked = picked.length === all.length ? [] : all.map((x) => x.id))}>{picked.length === all.length ? t('Keine') : t('Alle')}</Btn>
                {#if picked.length}
                  <Btn kind="word" onclick={() => void markPicked(true)}>{t('Gesehen')}</Btn>
                  <Btn kind="word" onclick={() => void markPicked(false)}>{t('Nicht gesehen')}</Btn>
                  {#if isAdmin}<Btn kind="word" onclick={() => (batch = true)}>{t('Bearbeiten')}</Btn>{/if}
                {/if}
                <Btn kind="word" quiet onclick={stopSelecting}>{t('Fertig')}</Btn>
              </div>
            {/if}
            <Episodes items={all} chosen={selecting ? picked : null} pick={togglePick} menu={episodeMenu} />
          {/if}
        {/if}
      {/snippet}
      <SeriesTabs label={item.title} season={away !== null ? outsideName(away) : current ? seasonName(current) : seasons.length ? t('Folgen') : ''} seasons={manySeasons ? seasonMenu : undefined} {cast} {castLoading} {tab} change={(v) => ((tab = v), stopSelecting())} eps={episodes} similar={alike.length || sets.length ? likes : undefined} extras={extras.length ? clips : undefined} />
    {:else}
      {#if castLoading}{@render railSkeleton('folks')}{:else if cast.length}<Rail title={t('Besetzung')} shape="folks"><People people={cast} /></Rail>{/if}
      {#if extrasLoading}{@render railSkeleton('extra')}{:else if extras.length}<Rail title={t('Extras')} shape="extra">{#each extras as x (x.id)}<ExtraTile extra={x} />{/each}</Rail>{/if}
      {#if relatedLoading}{@render railSkeleton('poster')}{:else}{@render collections()}{/if}
      {#if similarLoading}{@render railSkeleton('poster')}{:else if alike.length}<Rail title={t('Ähnliche Titel')}>{#each uniqueById(alike) as i (i.id)}<Tile item={i} />{/each}</Rail>{/if}
      {#if file}<FileRows {file} />{/if}
    {/if}
  </TitlePage>
{:else}
  <StateView state={view} retry={again}>
    {#snippet skeleton()}
      <div class="load">
        <span class="s-sk s-c n1"></span><span class="s-sk s-c n2"></span><span class="s-sk s-c n3"></span><span class="s-sk s-c n4"></span><span class="s-sk s-c n4"></span>
        <div class="track">{#each [0, 1, 2, 3, 4, 5, 6, 7, 8, 9] as n (n)}<span class="pic s-c s-sk"></span>{/each}</div>
      </div>
    {/snippet}
  </StateView>
{/if}
{#snippet credit()}{t('Regie')} <b>{directors.join(', ')}</b>{/snippet}

{#if batch && view.kind === 'ready'}
  <EpisodeBatch parentId={view.data.item.kind === 'series' ? seasonId : view.data.item.id} ids={picked} close={() => (batch = false)} saved={() => (toast(t('Gesichert')), stopSelecting(), void load())} />
{/if}
{#if fix && view.kind === 'ready'}<FixTitle mode={fix} item={view.data.item} close={() => (fix = '')} changed={() => void load()} />{/if}
{#if removal && removing}<DeleteSheet {removal} close={() => (removing = false)} />{/if}
{#if asking && outside.known}<RequestSheet card={outside.known.d.card} detail={outside.known.d} first={[away ?? ownNo ?? 0]} done={(r) => (outside.put({ request: r }, null), toast(t('Angefragt')), void outside.refresh())} late={() => void outside.refresh()} close={() => (asking = false)} />{/if}
{#if findSubs}
  {@const it = findSubs}
  <SubtitleSearch itemId={it.id} title={it.title} mediaSourceId={versionId || it.files[0]?.id} close={() => (findSubs = null)} saved={(m) => toast(m)} />
{/if}
{#if reporting && view.kind === 'ready' && tmdbOf(view.data.item.providerIds)}
  {@const rep = view.data}
  <ReportIssueSheet
    kind={rep.item.kind === 'series' ? 'tv' : 'movie'}
    tmdbId={tmdbOf(rep.item.providerIds) ?? 0}
    seasons={rep.seasons.filter((x) => (x.seasonNumber ?? 0) > 0).map((x) => ({ number: x.seasonNumber ?? 0, name: seasonName(x) }))}
    {...reporting}
    done={() => toast(t('Gemeldet'))}
    close={() => (reporting = null)} />
{/if}

<style>
  .act {
    display: grid;
    gap: var(--p-16);
    width: var(--p-350);
    max-width: 100%;
    padding: var(--p-28) 0 var(--p-14);
  }

  .chbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0 var(--p-4);
    padding-top: var(--p-12);
  }

  .chbar b {
    margin-right: auto;
    font-weight: 600;
  }

  .wait {
    display: grid;
    gap: var(--p-28);
    padding-top: var(--p-14);
  }

  .epsk {
    width: var(--p-334);
    max-width: 100%;
    height: var(--p-83);
  }

  .hd {
    width: var(--p-180);
    height: var(--p-20);
    margin: var(--p-4) 0;
  }

  .round {
    height: var(--p-88);
    border-radius: 50%;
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

  .load .track {
    margin-top: var(--p-32);
  }

  @media (max-width: 759px) {
    .act {
      width: 100%;
    }

    .load {
      padding-top: var(--p-262);
    }

    .n3 {
      width: 100%;
    }
  }
</style>
