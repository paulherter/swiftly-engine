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
  import { infoLine, ageText, castRail, heroPicture, ownRating, ratingText, uniqueById, type CastEntry } from '#lib/detail-rules';
  import Rail from '#lib/ui/Rail.svelte';
  import Tile from '#lib/ui/Tile.svelte';
  import ExtraTile from '#lib/ui/ExtraTile.svelte';
  import { versionDetail, versionLabel } from '#lib/extras-rules';
  import StateView from '#lib/ui/StateView.svelte';
  import { posterUrl, v1 } from '#lib/api/client';
  import { api } from '#lib/api/core';
  import type { Deletion, DiscoverCard, Extra, Item, Person, RequestRow, SeasonEpisode } from '#lib/api/types';
  import { forget, loading, recall, remember, keepShown, type Load } from '#lib/state/load';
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
  import { knownSeason, missingOf, readSeason } from '#lib/title/season-list';
  import Asking from '#lib/title/Asking.svelte';
  import { Elsewhere, type Put } from '#lib/title/elsewhere.svelte';
  import RequestSheet from '#lib/ui/RequestSheet.svelte';
  import RequestsOff from '#lib/ui/RequestsOff.svelte';
  import { aheadOf, hueOf, isOpen, isOpenRequest, isRead, mayAsk, outWord, requestWords, restComes, saysItself, seasonMark, seasonName as outsideName, seasonPicks, seasonRow, seasonState, stateLabel, TONES } from '#lib/requests';
  import { tonesOf } from '#lib/image-tone';
  import { outsideCast, outsideLine } from '#lib/outside-person';
  import AskedBy from '#lib/title/AskedBy.svelte';
  import { atFirst, libraryPage, outsideId, placeOf, type Known } from '#lib/title/outside';
  import OutTile from '#lib/ui/OutTile.svelte';
  import TrailerTile from '#lib/ui/TrailerTile.svelte';
  import type { MenuRow } from '#lib/parts/Menu.svelte';
  import { hold } from '#lib/parts/hold';
  import { openMenu } from '#lib/parts/menu';
  import { saveFile } from '#lib/save-file';
  import { toast } from '#lib/parts/toast';
  import { addToPlaylist } from '#lib/title-menu';
  import { deviceMenu } from '#lib/device-menu';
  import { remote } from '#lib/state/remote.svelte';
  import { features } from '#lib/state/features.svelte';
  import { news } from '#lib/state/library-news.svelte';
  import DeleteSheet from '#lib/title/DeleteSheet.svelte';
  import { isFor4k, type About } from '#lib/title/delete-rules';
  import { deletionWord } from '#lib/deletions';
  import AskDeleteSheet from '#lib/title/AskDeleteSheet.svelte';
  import DeletionSheet from '#lib/ui/DeletionSheet.svelte';
  import { events } from '#lib/state/events';
  import { removalOf, type Removal } from '#lib/title/removal.svelte';
  import { marks } from '#lib/state/marks.svelte';
  import { answer, drop, taken } from '#lib/state/visit.svelte';
  import { nextLook } from '#lib/state/request-live';
  import { allEpisodes, askBelow, below, goneFrom, itemPage, knownBelow, matched, missingPage, pageKey, seasonEpisodes, type Detail } from '#lib/title/detail';
  import { t } from '#lib/i18n';

  // One page for every title. One that is not here (`out`, by its number in the catalogue) has everything but the files: where "Abspielen"
  // stands it says "Anfragen", then how far the request is, and once the title has come the page goes on as its page in the library.
  // An address without a page of its own draws nothing: until the change it stays the loading page.
  const shown = (s: Load<Detail> | undefined) => (s?.kind === 'ready' && s.data.to ? undefined : s);
  /** What a tile or a request said of a title that is not here, until the catalogue answers. */
  const early = (i: string): Load<Detail> | undefined => ((k) => (k ? { kind: 'ready', data: missingPage(k) } : undefined))(atFirst(i));
  const named = $derived(queryParam(page.url, 'r'));
  const key = $derived(pageKey(page.params.id ?? '', named));
  let view = $state<Load<Detail>>(untrack(() => recall<Detail>(`item:${key}`) ?? shown(taken(itemPage, key)) ?? early(page.params.id ?? '') ?? loading));
  // Until the title is there the colour one comes from stays; then the page of the title says its own.
  stands(() => (view.kind === 'loading' || (view.kind === 'ready' && !view.data.none) ? undefined : plain));
  // Which user-data change is being saved.
  let saving = $state<'none' | 'favorite' | 'played'>('none');

  const id = $derived(page.params.id ?? '');
  /** the page in the library of the title that has just come: what stands stays until that one is whole */
  let came = '';
  /** The request it came by: who asked stays below the head as long as the page is open, and nothing moves up. */
  let cameBy = $state.raw<{ of: string; r: RequestRow } | null>(null);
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
    const [i, k] = [id, key];
    const before = recall<Detail>(`item:${k}`);
    // Seen before: shown at once, refreshed behind it.
    if (opened || view.kind !== 'ready') view = before ?? shown(taken(itemPage, k)) ?? (came === i && view.kind === 'ready' ? view : early(i)) ?? loading;
    // Of a title that was not here the router has just asked again.
    const r = await answer(itemPage, k, !opened || (!!before && !placeOf(i)));
    if (k !== key) return;
    if (r.kind === 'ready' && r.data.to) return void (r.data.out ? pass(r.data.to) : goto(r.data.to, { replace: true }));
    if (news.has(i)) return;
    // Seasons and episodes that are no longer there leave the other pages, too.
    if (view.kind === 'ready' && r.kind === 'ready') {
      news.drop(goneFrom(view.data, r.data));
    }
    if (r.kind !== 'ready' || !r.data.out?.bare) remember(`item:${k}`, r);
    // What was only known from a tile is no page that could stay when nothing answers.
    view = view.kind === 'ready' && view.data.out?.bare === 'loading' ? r : keepShown(view, r);
    if (r.kind === 'ready') fresh = i;
  }
  let passes = 0;
  /** The title has come: `to` is its page in the library. That one is fetched first, however long it takes, and until then nothing here changes. */
  async function pass(to: string) {
    const next = decodeURIComponent(/\/item\/([^/?]+)/.exec(to)?.[1] ?? '');
    if (came === next) return;
    came = next;
    const [turn, k] = [++passes, key];
    const left = () => turn !== passes || k !== key;
    for (let n = 0; ; n++) {
      const r = await answer(itemPage, next, true);
      if (left()) return;
      if (r.kind === 'ready') break;
      // Gone again: the title goes on as one that is not here.
      if (r.kind === 'error' && r.missing) return void (came = '');
      await new Promise((ok) => setTimeout(ok, nextLook(n, false, 'soon') ?? 0));
      if (left()) return;
    }
    forget(`item:${k}`);
    drop(itemPage, k);
    const r = outside.requestOf(away ?? undefined);
    cameBy = r && { of: next, r };
    void goto(to, { replace: true });
  }
  $effect(() => () => void passes++);
  $effect(() => {
    void key;
    passes++;
    versionId = '';
    fresh = held = '';
    untrack(() => {
      if (cameBy?.of !== id) cameBy = null;
      void load(true);
    });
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
  const mayDelete = $derived(!!session.user?.isAdmin && features.deleteTitle && view.kind === 'ready' && !view.data.out && ['movie', 'series'].includes(view.data.item.kind) ? view.data.item.id : '');
  $effect(() => {
    const of = mayDelete;
    if (of) void v1.deleteOffer(of).catch(() => false).then((yes) => (yes ? (deletable = of) : deletable === of && (deletable = '')));
  });
  // Who may not delete asks an administrator for it, and sees here how that stands.
  let wish = $state.raw<{ of: string; allowed: boolean; request: Deletion | null } | null>(null);
  let wishing = $state<'' | 'ask' | 'state'>('');
  $effect(() => {
    if (session.user && !session.user.isAdmin) void features.known();
  });
  const mayWish = $derived(!!session.user && !session.user.isAdmin && features.deleteRequests && view.kind === 'ready' && !view.data.out && ['movie', 'series'].includes(view.data.item.kind) ? view.data.item.id : '');
  const loadWish = (of: string) => v1.deletionOf(of).then((r) => of === mayWish && (wish = { of, ...r }), () => of === mayWish && (wish = null));
  $effect(() => {
    const of = mayWish;
    wishing = '';
    if (!of) return void (wish = null);
    void loadWish(of);
    return events.on('delete_request', () => void loadWish(of));
  });
  const wished = $derived(wish?.of === mayWish && wish.request?.own && ['open', 'declined'].includes(wish.request.state) ? wish.request : null);
  function remove(item: Item, about?: About) {
    removal = removalOf(item, about);
    removing = true;
  }
  $effect(() => {
    id;
    return () => ((removal = null), (removing = false));
  });
  let looked = 0;
  $effect(() => {
    const n = removal?.rev ?? 0;
    if (n !== looked && n > 0 && !untrack(() => news.has(id))) untrack(() => void load());
    looked = n;
  });
  // Something of this series went on another device.
  let heard = news.rev;
  $effect(() => {
    if (news.rev === heard) return;
    heard = news.rev;
    untrack(() => {
      if (view.kind === 'ready' && !news.has(id) && [...view.data.seasons, ...view.data.episodes, ...(eps.kind === 'ready' ? eps.items : [])].some((x) => news.has(x.id))) void load();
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
    if (placeOf(i)) return;
    const stays = came === i;
    // Here before: the rows stand at once as they were, and are asked for anew behind it.
    const known = knownBelow('people', i);
    const put = (p: Person[]) => {
      directors = p.filter((x) => x.kind.toLowerCase() === 'director').map((x) => x.name);
      cast = castRail(p);
    };
    if (known || !stays) put(known ?? []);
    castLoading = !known && !stays;
    below('people', i).then((p) => i === id && (put(p), (castLoading = false)), () => i === id && (castLoading = false));
  });

  // Of a title that is not here they come with it.
  $effect(() => {
    if (!out) return;
    const p = outsideCast(out.d.people);
    directors = p.filter((x) => x.kind === 'director').map((x) => x.name);
    cast = castRail(p);
    castLoading = out.bare === 'loading';
    extras = [];
    extrasLoading = false;
  });

  // Extras (trailers, featurettes …) of a movie or series, trailers first; a failure just leaves the row out.
  let extras = $state<Extra[]>([]);
  $effect(() => {
    const i = id;
    void tries;
    if (placeOf(i)) return;
    const known = knownBelow('extras', i);
    extras = uniqueById(known ?? []);
    extrasLoading = !known && came !== i;
    below('extras', i).then(
      (r) => i === id && ((extras = uniqueById(r)), (extrasLoading = false)),
      () => i === id && (extrasLoading = false)
    );
  });

  /** The best trailer on the net, while none lies beside the film. */
  const trailer = $derived(view.kind === 'ready' && !extras.some((x) => x.kind === 'trailer') ? view.data.item.remoteTrailers?.[0] : undefined);

  // Similar titles from the server (shared genres, cast, studio, close year; only what this user may see).
  let similar = $state<Item[]>([]);
  /** For a title that is not here what people watch who liked it, here or not. */
  let alikeOut = $state<DiscoverCard[]>([]);
  // The page sets its state twice while it opens: only another title, or a changed one, asks again.
  const stand = $derived(view.kind === 'ready' ? `${view.data.item.id}:${view.data.item.rev}:${tries}` : '');
  $effect(() => {
    if (!stand) return;
    const it = untrack(() => (view.kind === 'ready' ? view.data.item : null));
    if (!it) return;
    const place = placeOf(it.id);
    if (place) {
      const known = knownBelow('recommended', it.id);
      similar = [];
      alikeOut = known ?? [];
      similarLoading = !known;
      askBelow('recommended', it.id, () => v1.discoverRecommended(place.kind, place.tmdbId).then((l) => [...new Map(l.map((c) => [outsideId(c), c])).values()])).then((l) => it.id === id && ((alikeOut = l), (similarLoading = false)), () => it.id === id && (similarLoading = false));
      return;
    }
    const known = knownBelow('similar', it.id);
    similar = uniqueById(known ?? []);
    alikeOut = [];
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
  /** The seasons that were open on this page: they stand at once when somebody goes back to them. */
  const seen = new Map<string, Item[]>();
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
  const outside = new Elsewhere(() => void load(), (itemId, season, request) => {
    const series = view.kind === 'ready' && view.data.item.kind === 'series' && season !== undefined;
    void pass(libraryPage(itemId, series ? season : undefined, series ? request : ''));
  });
  /** The title of the page is not here. */
  const out = $derived(view.kind === 'ready' && view.data.item.id === id && !view.data.none ? view.data.out : undefined);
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
  // A title without a number is asked for by the request the link is about.
  let byRequest = $state<{ of: string; tmdbId: number } | null>(null);
  $effect(() => {
    const [of, r] = [id, named];
    if (r && !placeOf(of) && view.kind === 'ready' && !tmdbOf(view.data.item.providerIds)) v1.oneRequest(r).then((x) => of === id && (byRequest = { of, tmdbId: x.tmdbId }), () => {});
  });
  const outsideKind: 'movie' | 'tv' | '' = $derived(view.kind !== 'ready' || view.data.none || view.data.item.id !== id ? '' : view.data.item.kind === 'series' ? 'tv' : view.data.item.kind === 'movie' ? 'movie' : '');
  const outsideNo = $derived(view.kind === 'ready' ? (tmdbOf(view.data.item.providerIds) ?? (byRequest?.of === id ? byRequest.tmdbId : 0)) : 0);
  $effect(() => {
    const [kind, tmdbId, own, r, known] = [outsideKind, outsideNo, ownNos ? ownNos.split(',').map(Number) : [], named, out];
    untrack(() => {
      if (kind && tmdbId) outside.open({ place: { kind, tmdbId }, own: placeOf(id) ? null : own, named: r, known });
      // Between a title that has come and its page in the library what is known stays.
      else if (id !== came || (view.kind === 'ready' && view.data.item.id === id)) outside.close();
    });
  });
  $effect(() => () => outside.close());
  $effect(() => {
    if (view.kind !== 'ready') return;
    const no = away ?? toOpen;
    const own = no === null ? undefined : view.data.seasons.find((s) => s.seasonNumber === no);
    if (own) arrive(own.id);
    else if (outside.known && away !== null && !outside.missing.some((m) => m.number === away)) away = null;
    else if (toOpen !== null && outside.missing.some((m) => m.number === toOpen)) [away, toOpen] = [toOpen, null];
    else if (away === null && !view.data.seasons.length && outside.missing.length) {
      // The season somebody asked for, else the first that is not here; the specials only when there is nothing else.
      const asked = outside.requestOf()?.seasons.map((s) => s.season).filter((n) => outside.missing.some((m) => m.number === n));
      away = asked?.length ? Math.min(...asked) : (outside.missing.find((m) => m.number > 0 && m.mark !== 'have') ?? outside.missing.find((m) => m.number > 0) ?? outside.missing[0]).number;
    }
  });
  /** A season that came while it was open: its episodes stay where they are until the ones of the library can take their place. */
  let coming = '';
  function arrive(own: string) {
    if (coming === own) return;
    const [of, no] = [id, away];
    const go = () => of === id && no === away && openSeason(own, null);
    if (no === null || seen.has(own) || (view.kind === 'ready' && view.data.episodes.some((e) => e.parentId === own))) return void go();
    coming = own;
    seasonEpisodes(own).then((l) => void seen.set(own, l), () => {}).then(() => ((coming = ''), go()));
  }
  const openSeason = (own: string, no: number | null) => ([seasonId, away, toOpen, held] = [own || seasonId, no, null, id]);
  const ownNo = $derived(view.kind === 'ready' ? view.data.seasons.find((s) => s.id === seasonId)?.seasonNumber : undefined);
  /** The season of a series that is open, here or not. */
  const openNo = $derived(away ?? ownNo);
  /** What can be done about the open season stands above its episodes; for a title that is not here at all in its head. */
  const openPart = $derived(!!outside.known && seasonPicks(outside.known.d).find((s) => s.number === openNo)?.mark === 'part');
  /** It came while it was open, and the page has not gone over to the season of the library yet. */
  const arriving = $derived(away !== null && (outside.lands(away) || (view.kind === 'ready' && view.data.seasons.some((s) => s.seasonNumber === away))));
  /** The episodes the open season lacks, between the ones that are here. */
  let gaps = $state.raw<{ of: string; list: SeasonEpisode[] }>({ of: '', list: [] });
  const gapsOf = $derived(away === null && outsideNo && ownNo && outside.known && seasonPicks(outside.known.d).some((s) => s.number === ownNo && s.have > 0 && s.mark !== 'have') ? `${outsideNo} ${ownNo}` : '');
  $effect(() => {
    const of = gapsOf;
    if (!of) return;
    const [tmdbId, season] = of.split(' ').map(Number) as [number, number];
    gaps = { of, list: knownSeason(tmdbId, season) ?? [] };
    void readSeason(tmdbId, season).then((list) => list && of === gapsOf && (gaps = { of, list }));
  });
  // Read here and not in the list: the list of the season before is still asked while the next one loads.
  const lacking = $derived(eps.kind === 'ready' && gapsOf && gaps.of === gapsOf && !selecting ? missingOf(eps.items, gaps.list) : []);
  const deeds = $derived(away !== null ? !out && (!arriving || openPart) : !!outside.known && ownNo !== undefined && restComes(outside.known.d, outside.requestOf(ownNo), ownNo, named));
  /** The room that took. It stays when the season is here, as long as that is open: nobody loses the line they read. */
  let room = $state<{ season: number; height: number } | null>(null);
  const measured = (el: HTMLElement, season: number) => {
    const take = () => el.isConnected && (room = { season, height: el.offsetHeight });
    const seen = new ResizeObserver(take);
    seen.observe(el);
    return { update: (n: number) => ((season = n), take()), destroy: () => seen.disconnect() };
  };
  const landed = $derived(!deeds && !out && !!room && room.season === openNo && !openPart);
  function pickSeason(own: string, no: number | null) {
    room = null;
    openSeason(own, no);
  }
  /** Something of the series can still be asked for: a missing season, or the rest of one. */
  const canAsk = $derived(!!outside.known && !outside.known.bare && mayAsk(outside.known.rights, 'tv') && !outside.known.d.waitsForService && seasonPicks(outside.known.d).some(isOpen));
  /** The film is here in 4K only, and its HD comes from a server of its own. */
  const canAskHd = $derived(!!outside.known?.d.only4k && !out && mayAsk(outside.known.rights, 'movie') && !outside.known.d.waitsForService && !outside.known.d.request);
  /** A request of a film that is here: its 4K beside its HD, or one a link is about. */
  const besides = $derived(outsideKind === 'movie' && !out && outside.known ? ((r) => (r && (isOpenRequest(r) || isRead(r, named)) ? r : null))(outside.requestOf()) : null);
  let asking = $state(false);
  /** The window offers every season: what was asked for opens, so its state stands where the button was. A request that is gone leaves the address, too. */
  function asked(x: Put, was: RequestRow | null) {
    outside.put(x, was);
    if (!out && x.request === null && was?.id === named) void goto(libraryPage(id, wantNo === '' ? undefined : Number(wantNo)), { replace: true, reset: false });
    const of = out && x.request && x.request.id !== was?.id ? x.request.seasons.map((s) => s.season) : [];
    if (of.length && away !== null && !of.includes(away)) openSeason('', Math.min(...of));
  }
  $effect(() => {
    const s = seasonId;
    if (!s) return;
    // The season the series goes on in came with the page. Another one is asked for when it is opened, and again with the page.
    const have = view.kind === 'ready' ? view.data.episodes.filter((e) => e.parentId === s) : [];
    if (have.length) {
      seen.set(s, have);
      eps = { kind: 'ready', items: have };
      return;
    }
    const before = seen.get(s);
    eps = before ? { kind: 'ready', items: before } : { kind: 'loading' };
    seasonEpisodes(s).then(
      (items) => {
        if (before) news.drop(before.map((e) => e.id).filter((e) => !items.some((x) => x.id === e)));
        seen.set(s, items);
        if (s === seasonId) eps = { kind: 'ready', items };
      },
      () => s === seasonId && !before && (eps = { kind: 'failed' })
    );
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
  const canReport = $derived(view.kind === 'ready' && !view.data.out && issueRights.access.create && !!tmdbOf(view.data.item.providerIds) && (view.data.item.kind === 'movie' || view.data.item.kind === 'series'));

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
    const { item, seasons, target } = view.data;
    const series = item.kind === 'series';
    const main = item.kind === 'movie' || series;
    const mark = marks.of(item)?.rating;
    const rows: (MenuRow | false | null | undefined)[] = [
      goal && goal.at > 0 && { n: 'again', label: series ? t('Folge von vorn abspielen') : t('Von vorn abspielen'), href: goalHref(true) },
      !series && item.files.length > 1 && { n: 'queue', label: t('Fassung wählen'), pick: versions },
      series && target && { n: 'shuffle', label: t('Zufällige Folge'), pick: () => void anyEpisode(item.id) },
      goal && remote.targets.length > 0 && { n: 'cast', label: t('Abspielen auf …'), pick: () => deviceMenu(b, () => goal && { id: goal.item.id, startMs: goal.at, file: goal.file }) },
      main && { n: 'star', label: t('Bewerten'), dev: mark === undefined ? undefined : ownRating(mark), pick: () => rate(b, item) },
      (!series || target) && { n: 'listplus', label: t('Zur Wiedergabeliste'), pick: () => (series ? void allEpisodes(item.id).then((l) => addToPlaylist(l.map((e) => e.id)), () => toast(t('Das hat nicht geklappt'), 'warn')) : addToPlaylist([item.id])) },
      series && seasons.length > 0 && { n: 'checkC', label: t('Folgen wählen'), pick: () => ((tab = 'eps'), (away = null), (selecting = true)) },
      series && canAsk && { n: 'plus', label: t('Weitere Staffeln'), pick: () => (asking = true) },
      !series && canAskHd && { n: 'plus', label: t('In HD anfragen'), pick: () => (asking = true) },
      mayKeep && !series && item.files.length > 0 && { n: 'down2', label: t('Herunterladen'), pick: () => keep(item, item.files.length > 1 ? versionId || placeFile(item)?.id : '') },
      isAdmin && !series && item.files.length > 0 && { n: 'captions', label: t('Untertitel suchen'), pick: () => (findSubs = item) },
      isAdmin && main && { n: 'mag', label: t('Neu zuordnen'), pick: () => (fix = 'identify') },
      isAdmin && main && { n: 'pencil', label: t('Bearbeiten'), pick: () => (fix = 'edit') },
      isAdmin && main && { n: 'image', label: t('Bild wählen'), pick: () => (fix = 'image') },
      isAdmin && main && { n: 'reload', label: t('Metadaten aktualisieren'), pick: () => (fix = 'refresh') },
      canReport && { n: 'report', label: t('Problem melden'), pick: () => (reporting = { season: series ? (seasons.find((x) => x.id === seasonId)?.seasonNumber ?? 0) : 0, episode: 0 }) },
      isAdmin && main && features.deleteTitle && deletable === item.id && { n: 'trash', label: t('Löschen'), warn: true, pick: () => remove(item) },
      wished ? { n: 'trash', label: wished.state === 'declined' ? t('Löschen abgelehnt') : t('Löschen angefragt'), pick: () => (wishing = 'state') } : wish?.of === item.id && wish.allowed && { n: 'trash', label: t('Löschen anfragen'), pick: () => (wishing = 'ask') }
    ];
    openMenu(b, { title: item.title, rows: rows.filter((r): r is MenuRow => !!r) });
  }
  const main = (i: Item) => i.kind === 'movie' || i.kind === 'series';
  /** What this person gives the title, from 10 down to 1. */
  function rate(b: HTMLElement, item: Item) {
    const mark = marks.of(item)?.rating;
    const give = (rating: number | null) => void marks.set(item.id, { rating }).catch(() => toast(t('Das hat nicht geklappt'), 'warn'));
    const rows: MenuRow[] = Array.from({ length: 10 }, (_, i) => 10 - i).map((n) => ({ label: `${n}`, on: mark === n, pick: () => give(n) }));
    openMenu(b, { title: t('Deine Bewertung'), rows: mark === undefined ? rows : [...rows, 'line', { n: 'close', label: t('Entfernen'), pick: () => give(null) }] });
  }
  /** Some episode of the series; a special only when there is nothing else. */
  async function anyEpisode(series: string) {
    try {
      const { items } = await v1.items({ parentId: series, kind: 'episode', recursive: true, sort: 'random', limit: 20 });
      const e = items.find((i) => i.seasonNumber !== 0) ?? items[0];
      if (e) await goto(playHref(e.id));
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const mayKeep = $derived(session.user?.canDownload === true);
  const keep = (i: Item, file = '') => saveFile(api(`/items/${i.id}/download${file ? `?file=${file}` : ''}`));
  function episodeMenu(el: HTMLElement, e: Item) {
    const seen = !!marks.of(e)?.played;
    const rows: (MenuRow | false)[] = [
      { n: 'play', label: t('Abspielen'), href: playHref(e.id) },
      { n: seen ? 'close' : 'check', label: seen ? t('Als nicht gesehen') : t('Als gesehen'), pick: () => void marks.set(e.id, { played: !seen }).catch(() => toast(t('Das hat nicht geklappt'), 'warn')) },
      { n: 'listplus', label: t('Zur Wiedergabeliste'), pick: () => addToPlaylist([e.id]) },
      mayKeep && e.files.length > 0 && { n: 'down2', label: t('Herunterladen'), pick: () => keep(e) },
      isAdmin && e.files.length > 0 && { n: 'captions', label: t('Untertitel suchen'), pick: () => (findSubs = e) },
      canReport && { n: 'report', label: t('Problem melden'), pick: () => (reporting = { season: e.seasonNumber ?? 0, episode: e.episodeNumber ?? 0 }) }
    ];
    openMenu(el, { title: e.title, rows: rows.filter((r): r is MenuRow => !!r) });
  }
  const manySeasons = $derived(view.kind === 'ready' && view.data.seasons.length + outside.missing.length > 1);
  function seasonMenu(b: HTMLElement) {
    if (view.kind !== 'ready') return;
    const rows = seasonRow(uniqueById(view.data.seasons), outside.missing).map((s): MenuRow => {
      if (!('number' in s)) return { label: seasonName(s), on: away === null && s.id === seasonId, pick: () => pickSeason(s.id, null) };
      const word = s.mark === 'have' ? t('da') : seasonMark(outside.known!.d, outside.requestOf(s.number), s.number);
      return { n: isOpen(s) && canAsk ? 'plus' : undefined, label: outsideName(s.number), dev: word, on: s.number === away, pick: () => (stopSelecting(), pickSeason('', s.number)) };
    });
    openMenu(b, { title: t('Staffel wählen'), rows });
  }
  // The wide picture of a title that is not here, else its poster, and the page in its hue; without any it gets a hue of its own.
  const top = $derived(out ? (out.d.backdrop ?? out.d.card.poster ?? null) : null);
  let wide = $state<string | null>(null);
  let tone = $state<number | null>(null);
  $effect(() => {
    const p = top;
    if (!p) return void ([wide, tone] = [null, null]);
    void posterUrl(p, 'wide').then(async (u) => {
      const l = u ? await tonesOf(u) : [];
      if (p === top) [wide, tone] = [u, l[0] ?? (u ? null : hueOf(outsideNo))];
    });
  });
  /** What stands beside the rating of a title that is not here: the day it comes out, and where its request is while the button says something else. */
  function standing(k: Known, r: RequestRow | null) {
    const season = k.d.card.kind === 'tv' ? (away ?? undefined) : undefined;
    const state = season === undefined ? (r?.state ?? k.d.request?.state ?? null) : seasonState(k.d, r, season);
    const st = state && !['available', 'partially_available'].includes(state) && !saysItself(state, r, !!k.rights?.manage) ? stateLabel({ state, progress: r?.progress, error: r?.error }) : null;
    const ahead = aheadOf(k.d, r, season);
    return [
      ahead ? { n: 'cal' as const, text: outWord(ahead) } : null,
      st ? { dot: TONES[st.tone], text: st.text } : null
    ].filter((x) => x !== null);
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

{#if view.kind === 'ready' && view.data.none}
  <div class="mid">
    {#if view.data.none === 'off'}<RequestsOff />
    {:else}<State n="requests" title={t('Nicht auf deinem Server')} text={t('Du darfst nichts anfragen. Ein Administrator kann es dir erlauben.')} />{/if}
  </div>
{:else if view.kind === 'ready'}
  {@const item = view.data.item}
  {@const k = out ? (outside.known ?? out) : null}
  {@const mine = k ? outside.requestOf(item.kind === 'series' ? (away ?? undefined) : undefined) : cameBy?.of === item.id ? cameBy.r : null}
  {@const ud = marks.of(item)}
  {@const series = item.kind === 'series'}
  {@const file = item.files.find((f) => f.id === versionId) ?? item.files[0]}
  {@const kind = heroPicture(item.images)}
  {@const facts = [item.communityRating ? { n: 'star' as const, text: ratingText(item.communityRating) } : null, ud?.rating !== undefined && main(item) ? { text: t('Du: {n}', { n: ownRating(ud.rating) }) } : null, item.officialRating ? { text: ageText(item.officialRating) } : null, ...(k ? standing(k, mine) : [])].filter((x) => x !== null)}
  {@const said = !!mine && requestWords(mine, session.user).length > 0}
  {@const crew = directors.length > 0 && !series}
  {@const waits = castLoading && !series}
  {@const meta = k ? outsideLine(k.d.card.kind, item.year, k.d, seasonPicks(k.d).filter((s) => s.number > 0).length) : infoLine(item, { seasons: view.data.seasons.length })}
  {#snippet credit()}{#if crew}{t('Regie')} <b>{directors.join(', ')}</b>{#if said}<br />{/if}{:else if waits}&nbsp;{#if said}<br />{/if}{/if}{#if mine}<AskedBy request={mine} />{/if}{/snippet}
  {#snippet clips()}{#each extras as x (x.id)}<ExtraTile extra={x} />{/each}{#if trailer}<TrailerTile {trailer} {item} backdrop={k ? top : null} />{/if}{/snippet}
  {#snippet similars()}{#each uniqueById(alike) as i (i.id)}<Tile item={i} />{/each}{#each alikeOut as c (outsideId(c))}<OutTile title={c} here={c.inLibrary} request={c.request} />{/each}{/snippet}
  <TitlePage name={item.title} {meta} picture={kind && { id: item.id, kind, of: item }} wide={k ? wide : null} tint={k ? (tone ?? (top ? null : hueOf(outsideNo))) : null} {facts} text={item.overview} credit={crew || waits || said ? credit : undefined} tight={!series}>
    {#snippet act()}
      {#if k}
        <Asking d={k.d} rights={k.rights} request={mine} season={series ? (away ?? undefined) : undefined} head bare={k.bare} rows={canAsk ? [{ n: 'plus', label: t('Weitere Staffeln'), pick: () => (asking = true) }] : []} put={asked} reload={() => (k.bare ? load() : outside.refresh())} />
      {:else}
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
        {#if besides && outside.known}
          <Asking d={outside.known.d} rights={outside.known.rights} request={besides} wipe={mayDelete && deletable === item.id ? () => remove(item, { is4k: isFor4k(besides) }) : undefined} put={asked} reload={() => outside.refresh()} />
        {/if}
      {/if}
    {/snippet}

    {#if series}
      {@const seasons = view.data.seasons}
      {@const current = seasons.find((s) => s.id === seasonId)}
      {#snippet act(season: number)}
        {@const k = outside.known}
        {#if k}
          <Asking d={k.d} rights={k.rights} request={outside.requestOf(season)} {season} wipe={mayDelete && deletable === item.id ? () => remove(item, { season, is4k: isFor4k(outside.requestOf(season)) }) : undefined} put={asked} reload={() => outside.refresh()} />
        {/if}
      {/snippet}
      {#snippet likes()}
        {@render collections()}
        <div class="pgrid">{@render similars()}</div>
      {/snippet}
      {#snippet episodes()}
        {#if deeds && openNo !== undefined}
          <!-- One place for every season: a deed that is under way ends here, whichever is open by then. -->
          <div class="act" use:measured={openNo} style:min-height={arriving && room ? `${room.height}px` : undefined}>{@render act(openNo)}</div>
        {:else if landed}
          <div class="act" style:min-height="{room?.height}px"><div class="s-side-btn s-wait s-c">{t('Auf deinem Server')}</div></div>
        {/if}
        {#if away !== null}
          <SeasonAway tmdbId={outsideNo} season={away} />
        {:else}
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
            <Episodes items={all} away={lacking} chosen={selecting ? picked : null} pick={togglePick} menu={episodeMenu} />
          {/if}
        {/if}
      {/snippet}
      <SeriesTabs label={item.title} season={away !== null ? outsideName(away) : current ? seasonName(current) : seasons.length ? t('Folgen') : ''} seasons={manySeasons ? seasonMenu : undefined} {cast} {castLoading} {tab} change={(v) => ((tab = v), stopSelecting())} eps={episodes} similar={alike.length || alikeOut.length || sets.length ? likes : undefined} extras={extras.length || trailer ? clips : undefined} />
    {:else}
      {#if castLoading}{@render railSkeleton('folks')}{:else if cast.length}<Rail title={t('Besetzung')} shape="folks"><People people={cast} /></Rail>{/if}
      {#if extrasLoading}{@render railSkeleton('extra')}{:else if extras.length || trailer}<Rail title={t('Extras')} shape="extra">{@render clips()}</Rail>{/if}
      {#if relatedLoading}{@render railSkeleton('poster')}{:else}{@render collections()}{/if}
      {#if similarLoading}{@render railSkeleton('poster')}{:else if alike.length || alikeOut.length}<Rail title={t('Ähnliche Titel')}>{@render similars()}</Rail>{/if}
      <!-- Last, once nothing above can push it down any more. -->
      {#if file && !castLoading && !extrasLoading && !relatedLoading && !similarLoading}<FileRows {file} />{/if}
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

{#if batch && view.kind === 'ready'}
  <EpisodeBatch parentId={view.data.item.kind === 'series' ? seasonId : view.data.item.id} ids={picked} close={() => (batch = false)} saved={() => (toast(t('Gesichert')), stopSelecting(), void load())} />
{/if}
{#if fix && view.kind === 'ready'}<FixTitle mode={fix} item={fix === 'identify' ? matched(view.data.item, versionId) : view.data.item} close={() => (fix = '')} changed={() => void load()} />{/if}
{#if wishing === 'ask' && view.kind === 'ready'}<AskDeleteSheet item={view.data.item} seasons={view.data.seasons.flatMap((s) => (s.seasonNumber === undefined ? [] : [{ number: s.seasonNumber, name: seasonName(s) }]))} done={(d) => ((wish = { of: d.itemId, allowed: true, request: d }), toast(t('Löschen angefragt')), void loadWish(id))} close={() => (wishing = '')} />{/if}
{#if wishing === 'state' && wished}<DeletionSheet deletion={wished} link={false} again={wish?.allowed ? () => (wishing = 'ask') : undefined} changed={(d) => (d && toast(deletionWord(d).text), void loadWish(id))} close={() => (wishing = '')} />{/if}
{#if removal && removing}<DeleteSheet {removal} close={() => (removing = false)} />{/if}
{#if asking && outside.known}<RequestSheet card={outside.known.d.card} detail={outside.known.d} first={[away ?? ownNo ?? 0]} done={(r) => (asked({ request: r }, null), toast(t('Angefragt')), void outside.refresh())} late={() => void outside.refresh()} close={() => (asking = false)} />{/if}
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
  .mid {
    display: grid;
    min-height: 100dvh;
    place-content: center;
  }

  .act {
    display: grid;
    align-content: start;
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
