<script lang="ts">
  import { tick, untrack, type Snippet } from 'svelte';
  import { MediaQuery } from 'svelte/reactivity';
  import Btn from '../parts/Btn.svelte';
  import Chip from '../parts/Chip.svelte';
  import State from '../parts/State.svelte';
  import { openMenu } from '../parts/menu';
  import { toast } from '../parts/toast';
  import { letterAt } from '../alphabet-rail';
  import { v1, ApiError } from '../api/client';
  import type { GenreCount, Item, ItemsQuery, LetterIndex, UserDataPatch } from '../api/types';
  import { count } from '../format';
  import { t } from '../i18n';
  import { hasPicture } from '../home-rules';
  import { depthOf, laid, placeOf, shapeOf, stretch, titleAt, type GridShape } from '../long-grid';
  import { genreKey, spelled } from '../library-genre';
  import { FILTERS, SORTINGS, filterLabel, lettersFit, sortLabel, wishQuery } from '../library-rules';
  import { marks } from '../state/marks.svelte';
  import { keepShown, loading, recall, remember, settle, type Load } from '../state/load';
  import { news } from '../state/library-news.svelte';
  import { renewed, settled, type Rows } from '../state/renewed';
  import { session } from '../state/session.svelte';
  import { shelf } from '../state/shelf.svelte';
  import { addToCollection, listTitles } from '../title-menu';
  import Glow from './Glow.svelte';
  import LetterRail from './LetterRail.svelte';
  import NameSheet from './NameSheet.svelte';
  import StateView from './StateView.svelte';
  import Tile from './Tile.svelte';

  // A library: its title, the two chips (filter with the genres, order), the posters, and the letters at the side when it
  // stands by name. The engine orders and filters; titles come in pages.
  type Props = {
    /** what belongs here at all */ base: ItemsQuery;
    title: Snippet;
    /** the genres of this kind stand in the filter menu */ genresOf?: { kind: 'movie' | 'series'; libraryId?: string };
    genre?: string;
    ongenre?: (name: string) => void;
    /** nothing here, and nothing was filtered */ empty?: Snippet;
    /** nothing at all here: only `empty` shows, without the title */ bare?: boolean;
    /** the light at the top, instead of the hue of the first poster */ hue?: number;
    children?: Snippet;
  };
  let { base, title, genresOf, genre = '', ongenre, empty, bare = false, hue, children }: Props = $props();

  type Data = { items: Item[]; total: number; next: string | undefined; tail: 'idle' | 'loading' | 'stuck' };
  const filters = $derived(FILTERS.filter((f) => !base.favorite || f !== 'watchlist'));
  // The spelling of a genre changes once the list of them arrives: that must not load the titles again.
  const wish = $derived({ sort: shelf.sort, turned: shelf.turned, filter: filters.includes(shelf.filter) ? shelf.filter : ('all' as const), genre: genreKey(genre), seed: shelf.seed });
  const place = $derived(JSON.stringify(base));
  const query = $derived<ItemsQuery>({ ...base, ...wishQuery(wish) });
  const key = $derived(`shelf:${place}:${JSON.stringify(wishQuery(wish))}`);
  const narrowed = $derived(wish.filter !== 'all' || !!wish.genre);
  // On the watchlist a title that is no longer kept goes at once.
  const kept = (l: Item[]) => news.still(base.favorite ? l.filter((i) => marks.of(i)?.isFavorite !== false) : l);

  // Always replaced as a whole, never changed inside: a big library must not pay for watching every field of every title.
  let view = $state.raw<Load<Data>>(untrack(() => recall<Data>(key)) ?? loading);
  let shownPlace = '';
  const shown = $derived(view.kind === 'ready' ? kept(view.data.items) : []);
  const gone = $derived(view.kind === 'ready' ? view.data.items.length - shown.length : 0);
  const nothing = $derived(view.kind === 'empty' || (view.kind === 'ready' && !narrowed && gone > 0 && !shown.length && !view.data.next));

  // Choosing several titles, started from the menu of one. Another list, filter or order ends it.
  let picked = $state<string[] | null>(null);
  $effect(() => {
    void key;
    picked = null;
  });
  const toggle = (id: string) => (picked = picked?.includes(id) ? picked.filter((x) => x !== id) : [...(picked ?? []), id]);
  const chosenMenu = (b: HTMLElement, l: Item[]) =>
    openMenu(b, {
      title: t('{n} gewählt', { n: l.length }),
      rows: [
        { n: 'bookmarkO', label: t('Merken'), pick: () => void markAll(l, { isFavorite: true }) },
        { n: 'check', label: t('Als gesehen'), pick: () => void markAll(l, { played: true }) },
        { n: 'close', label: t('Als nicht gesehen'), pick: () => void markAll(l, { played: false }) },
        { n: 'listplus', label: t('Zur Wiedergabeliste'), pick: () => void listTitles(l) },
        ...(session.user?.isAdmin ? [{ n: 'plus' as const, label: t('Zur Sammlung'), pick: () => addToCollection(l.map((i) => i.id)) }] : [])
      ]
    });
  async function markAll(l: Item[], patch: UserDataPatch) {
    picked = null;
    const done = await Promise.allSettled(l.map((i) => marks.set(i.id, patch)));
    if (done.some((r) => r.status === 'rejected')) toast(t('Das hat nicht geklappt'), 'warn');
  }

  let renewing: Promise<unknown> | undefined;
  // What the rest of the list turned out to be, read behind it, until it is in the list.
  let late: ((d: Data) => Data) | undefined;
  /** Shows the list and keeps it. */
  function put(d: Data) {
    const data = late?.(d) ?? d;
    late = undefined;
    view = { kind: 'ready', data };
    remember(key, view);
  }
  async function settleRest(k: string, was: Item[], read: () => Promise<Rows<Item>>) {
    const fresh = await read().catch(() => undefined);
    if (!fresh || k !== key || view.kind !== 'ready') return;
    const mine = view.data;
    // The same list opened once more since may have been read further than this one.
    const known = recall<Data>(k);
    if (known?.kind !== 'ready' || known.data.items !== mine.items || !settled(mine, was, fresh)) return;
    late = (d) => ({ ...d, ...settled(d, was, fresh) });
    // The next page is on its way: both go in together.
    if (mine.tail !== 'loading') put(mine);
  }
  async function load() {
    const k = key;
    late = undefined;
    // Seen before: there at once, fresh behind it. Another order or filter keeps the old posters until its own are here.
    const known = recall<Data>(k);
    view = known ?? (shownPlace === place && view.kind === 'ready' ? view : loading);
    shownPlace = place;
    const old: Rows<Item> = known?.kind === 'ready' ? known.data : { items: [], total: -1, next: undefined };
    const q = query;
    const limit = Math.min(500, Math.max(100, old.items.length));
    const asked = (renewing = settle(() => renewed(old, (cursor) => v1.items({ ...q, limit, cursor })), (p) => p.items.length === 0 && !narrowed));
    const r = await asked;
    if (renewing === asked) renewing = undefined;
    if (k !== key) return;
    const next: Load<Data> = r.kind === 'ready' ? { kind: 'ready', data: { items: r.data.items, total: r.data.total, next: r.data.next, tail: 'idle' } } : r;
    remember(k, next);
    view = keepShown(view, next);
    if (r.kind === 'ready' && r.data.rest) void settleRest(k, r.data.items, r.data.rest);
  }
  $effect(() => {
    void key;
    untrack(() => void load());
  });

  let wanted = 0; // the place in the list a jump is on its way to
  /** The next page, or on a jump every page up to its title: laid out once at the end. */
  async function more(): Promise<void> {
    if (view.kind !== 'ready' || !view.data.next || view.data.tail === 'loading') return;
    const k = key;
    // What stands is being asked for anew: more of it goes behind that answer, not behind the old one.
    if (renewing) {
      await renewing;
      return k === key ? more() : undefined;
    }
    const d = view.data;
    view = { kind: 'ready', data: { ...d, tail: 'loading' } };
    let { total, next } = d;
    const items = [...d.items];
    try {
      do {
        const p = await v1.items({ ...query, limit: items.length <= wanted ? 500 : 100, cursor: next });
        if (k !== key) return;
        items.push(...p.items);
        ({ total, nextCursor: next } = p);
      } while (next && items.length <= wanted);
      put({ items, total, next, tail: 'idle' });
    } catch (e) {
      if (!(e instanceof ApiError)) throw e;
      if (k === key) view = { kind: 'ready', data: { items, total, next, tail: 'stuck' } };
    }
  }
  let sentinel: HTMLElement | undefined = $state();
  const follows = $derived(view.kind === 'ready' ? view.data.next : undefined);
  $effect(() => {
    // Watched anew behind every page: whoever is at the new end before the next picture never had it outside the window, and an
    // observer only tells what changes.
    void follows;
    if (!sentinel) return;
    const io = new IntersectionObserver((es) => es.some((e) => e.isIntersecting) && void more(), { rootMargin: '900px' });
    io.observe(sentinel);
    return () => io.disconnect();
  });

  // The genres this person may see here.
  let genres = $state<GenreCount[]>([]);
  $effect(() => {
    const ask = genresOf ? { kind: genresOf.kind, libraryId: genresOf.libraryId } : null;
    let gone = false;
    genres = [];
    if (ask) v1.genres(ask).then((g) => !gone && (genres = g), () => {});
    return () => void (gone = true);
  });
  const lit = $derived(spelled(genres, genre));

  const pickFilter = (f: typeof shelf.filter) => {
    shelf.filter = f;
    if (genre) ongenre?.('');
  };
  const pickGenre = (g: string) => {
    shelf.filter = 'all';
    ongenre?.(g);
  };
  const all = () => pickFilter('all');
  const ruleKind = $derived(base.kind === 'movie' || base.kind === 'series' ? base.kind : undefined);
  let saving = $state(false);
  async function saveList(name: string) {
    if (!ruleKind) return;
    await v1.createRuleList(name, { kind: ruleKind, libraryId: base.libraryId, ...wishQuery(wish), ...(genre && { genre: lit }) });
    saving = false;
    toast(t('Wiedergabeliste angelegt'));
  }
  const filterMenu = (e: MouseEvent & { currentTarget: HTMLElement }) =>
    openMenu(e.currentTarget, {
      title: t('Filtern'),
      rows: [
        ...filters.map((f) => ({ label: filterLabel(f), on: !lit && wish.filter === f, pick: () => pickFilter(f) })),
        ...(genres.length ? (['line'] as const) : []),
        ...genres.map((g) => ({ label: g.name, on: lit === g.name, pick: () => pickGenre(g.name) })),
        // What is shown now as a list that fills itself.
        ...(narrowed && ruleKind ? ['line' as const, { n: 'listplus' as const, label: t('Als Liste sichern'), pick: () => (saving = true) }] : [])
      ]
    });
  const sortMenu = (e: MouseEvent & { currentTarget: HTMLElement }) =>
    openMenu(e.currentTarget, {
      title: t('Sortieren'),
      rows: [
        ...SORTINGS.map((s) => ({ label: sortLabel(s), on: shelf.sort === s, pick: () => ((shelf.sort = s), (shelf.turned = false), (shelf.seed = Math.floor(Math.random() * 2 ** 31))) })),
        { n: 'sort', label: t('Umgekehrt'), pick: () => (shelf.turned = !shelf.turned) }
      ]
    });

  // The letters: the engine says which there are and where each starts.
  let letters = $state<LetterIndex | undefined>();
  $effect(() => {
    if (!lettersFit(wish)) return void (letters = undefined);
    const k = key;
    const { kind, libraryId } = base;
    if (base.favorite) return void (letters = undefined);
    v1.letters({ kind, libraryId, genre: wish.genre || undefined, recursive: true }).then((l) => k === key && (letters = l), () => {});
  });
  const railOn = $derived(!!letters?.shown && view.kind === 'ready');
  let grid: HTMLElement | undefined = $state();
  // Which tiles are built (long-grid.ts). Measured anew whenever the grid gets another size.
  let shape = $state.raw<GridShape | undefined>();
  let passed = $state(0); // px of the grid above the window
  let high = $state(innerHeight);
  let held = $state(''); // the title that has the focus
  const part = $derived(laid(stretch(shown.length, shape, passed, high), shown.length, shape, held ? shown.findIndex((i) => i.id === held) : -1));
  const built = $derived(part.runs.flatMap((r, n) => [...(n ? [null] : []), ...shown.slice(r.from, r.to).map((item, i) => ({ item, at: r.from + i }))]));
  const above = () => (grid ? scrollY - depthOf(grid) : 0);
  const focused = (e: FocusEvent & { currentTarget: HTMLElement }) => {
    // From tile to tile the next one says so itself; a window that goes to the back keeps its focus.
    if (e.type === 'focusout' && (e.currentTarget.contains(e.relatedTarget as Node | null) || e.currentTarget.contains(document.activeElement))) return;
    const on = e.type === 'focusin' ? (e.target as Element).closest('[role=listitem]') : null;
    held = on ? (built[[...e.currentTarget.children].indexOf(on)]?.item.id ?? '') : '';
  };
  // The title at the upper edge, how far it is past it, and where that was: it stays there when the rows get another shape.
  let reading: { n: number; past: number; y: number } | undefined;
  const note = (y: number) => {
    if (!shape || Math.abs((reading?.y ?? -9) - scrollY) < 2) return;
    const n = titleAt(y + topbar(), shown.length, shape);
    reading = y > 0 ? { n, past: (y + topbar() - placeOf(n, shape)) / shape.pitch, y: scrollY } : undefined;
  };
  $effect(() => {
    if (!grid) return;
    const g = grid;
    const measure = () => {
      const s = shapeOf(g);
      if (s && (s.cols !== shape?.cols || s.pitch !== shape.pitch)) {
        const was = shape && reading;
        shape = s;
        if (was)
          // Once the grid is as high as it is now.
          void tick().then(() => {
            scrollTo({ top: depthOf(g) + placeOf(was.n, s) + was.past * s.pitch - topbar(), behavior: 'instant' });
            reading = { ...was, y: scrollY };
            passed = above();
          });
      }
      [passed, high] = [above(), innerHeight];
    };
    untrack(measure);
    const ro = new ResizeObserver(measure);
    ro.observe(g);
    return () => ro.disconnect();
  });
  let top = $state<string | undefined>(); // the letter under the top edge while scrolling
  let touched = $state<string | undefined>(); // the letter jumped to, until the next scroll
  let jumping = 0;
  let touchedAt = 0;

  const topbar = () => parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--size-topbar')) || 64;
  function onscroll() {
    if (touched && Date.now() - touchedAt > 700) touched = undefined; // the jump's own scroll keeps its letter lit for a moment
    if (!grid) return;
    const y = (passed = above());
    note(y);
    if (railOn && letters && shape) top = letterAt(letters.entries, titleAt(y + topbar() + 24, shown.length, shape));
  }

  // Jump: load the pages on the way, then put the first title of the letter under the bar.
  async function jump(letter: string, scrub: boolean) {
    const e = letters?.entries.find((x) => x.letter === letter);
    if (!e) return;
    const mine = ++jumping;
    touched = letter;
    touchedAt = Date.now();
    wanted = e.first;
    while (mine === jumping && view.kind === 'ready' && view.data.items.length <= e.first && view.data.next && view.data.tail !== 'stuck') {
      if (view.data.tail === 'loading') await new Promise((r) => setTimeout(r, 30));
      else await more();
    }
    if (mine === jumping) wanted = 0;
    if (mine !== jumping || view.kind !== 'ready' || !grid) return;
    await tick();
    if (!shape) return;
    const down = placeOf(Math.min(e.first, view.data.items.length - 1), shape);
    const where = () => Math.max(0, down - above() + window.scrollY - topbar() - 12);
    const y = where();
    // a short hop glides, a long one lands at once (a long glide crosses the whole library)
    const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
    const glide = !scrub && !calm && Math.abs(y - window.scrollY) <= window.innerHeight * 1.5;
    window.scrollTo({ top: y, behavior: glide ? 'smooth' : 'instant' });
    if (glide) return;
    // The page may still settle: land again until the title stays put.
    for (let n = 0, still = 0; n < 20 && still < 3 && mine === jumping; n++) {
      await new Promise((r) => requestAnimationFrame(r));
      const again = where();
      if (Math.abs(again - window.scrollY) < 2) still++;
      else {
        still = 0;
        window.scrollTo({ top: again, behavior: 'instant' });
      }
    }
  }
  const wide = new MediaQuery('min-width: 760px', true);
  const lead = $derived(view.kind === 'ready' && hasPicture(view.data.items[0]?.images, 'primary') ? view.data.items[0] : undefined);
</script>

{#if saving}<NameSheet title={t('Als Liste sichern')} initial={lit || filterLabel(wish.filter)} action={t('Sichern')} save={saveList} close={() => (saving = false)} />{/if}

<svelte:window {onscroll} onresize={() => ([passed, high] = [above(), innerHeight])} />

<!-- How many there are: beside the title, on a phone behind the chips. -->
{#snippet many()}{#if view.kind === 'ready'}<span class="libcount">{count(view.data.total - gone)}</span>{/if}{/snippet}

<Glow hue={hue ?? (view.kind === 'loading' || lead ? undefined : null)} id={lead?.id} of={lead} />
<div class="content pad-top titled" style="gap: 0">
  {#if !(bare && nothing)}
    <div class="libhead">
      {@render title()}
      {#if wide.current || nothing}{@render many()}{/if}
    </div>
  {/if}
  {#if view.kind === 'ready' && !nothing}
    {@const d = { ...view.data, items: shown }}
    {#if picked}
      {@const chosen = d.items.filter((i) => picked?.includes(i.id))}
      <div class="chbar" role="toolbar" aria-label={t('Mehrere wählen')}>
        <b aria-live="polite">{t('{n} gewählt', { n: chosen.length })}</b>
        {#if chosen.length}<Btn kind="word" aria-haspopup="menu" onclick={(e: MouseEvent & { currentTarget: HTMLElement }) => chosenMenu(e.currentTarget, chosen)}>{t('Aktionen')}</Btn>{/if}
        <Btn kind="word" quiet onclick={() => (picked = null)}>{t('Fertig')}</Btn>
      </div>
    {:else}
      <div class="s-chips row">
        <Chip n="funnel" on={narrowed || undefined} aria-haspopup="menu" aria-expanded="false" aria-label="{t('Filtern')}: {lit || filterLabel(wish.filter)}" onclick={filterMenu}>{lit || filterLabel(wish.filter)}</Chip>
        <Chip n="sort" aria-haspopup="menu" aria-expanded="false" aria-label="{t('Sortieren')}: {sortLabel(shelf.sort)}" onclick={sortMenu}>{sortLabel(shelf.sort)}</Chip>
        {#if !wide.current}{@render many()}{/if}
      </div>
    {/if}
    {#if d.items.length}
      <div class="pgrid" bind:this={grid} style:padding-top="{part.before}px" style:padding-bottom="{part.after}px" onfocusin={focused} onfocusout={focused} role="list">
        {#each built as b (b?.item.id ?? '')}{#if b}<div class="one" role="listitem" aria-setsize={d.total - gone} aria-posinset={b.at + 1}><Tile item={b.item} picking={picked ? { on: picked.includes(b.item.id), toggle: () => toggle(b.item.id) } : undefined} choose={() => (picked = [b.item.id])} /></div>{:else}<div class="between" style:height="{part.between}px" role="presentation"></div>{/if}{/each}
      </div>
      {#if d.next}
        <div bind:this={sentinel} class="end"></div>
        {#if d.tail === 'stuck'}<div class="again"><Btn kind="side" compact n="reload" onclick={() => more()}>{t('Nochmal versuchen')}</Btn></div>{/if}
      {/if}
      {#if railOn && letters}
        <LetterRail letters={letters.entries.map((e) => e.letter)} lit={touched ?? top ?? letters.entries[0]?.letter} onjump={jump} />
      {/if}
    {:else}
      <div class="none"><State n="funnel" title={t('Nichts dabei')}>{#snippet ways()}<Btn kind="side" compact onclick={all}>{t('Alle zeigen')}</Btn>{/snippet}</State></div>
    {/if}
  {:else}
    <StateView state={view.kind === 'ready' ? { kind: 'empty' } : view} retry={load} {empty}>
      {#snippet skeleton()}
        <div class="s-chips row" aria-hidden="true"><span class="sk s-c wait"></span><span class="sk s-c wait"></span></div>
        <div class="pgrid">
          {#each Array(18) as _, n (n)}<div class="tile"><div class="sk pic"></div><div class="sk" style="width: 60%; height: 12px"></div></div>{/each}
        </div>
      {/snippet}
    </StateView>
  {/if}
  {@render children?.()}
</div>

<style>
  .chbar {
    position: sticky;
    top: calc(var(--size-topbar) + var(--p-28) + env(safe-area-inset-top));
    z-index: 2;
    display: flex;
    align-items: center;
    gap: 0 var(--p-4);
    padding-top: var(--p-4);
    background: var(--color-surface-base);
  }

  /* Below the blur under the top bar, which reaches further down on a phone. */
  @media (max-width: 759px) {
    .chbar {
      top: calc(var(--size-topbar) + var(--p-44) + env(safe-area-inset-top));
    }
  }

  .chbar b {
    margin-right: auto;
    font-weight: 600;
  }

  .row {
    align-items: center;
    padding-top: var(--p-12);
  }

  .wait {
    flex: none;
    width: var(--p-84);
    height: var(--h-chip);
  }

  .one {
    display: contents;
  }

  /* Every row is as high as the next one: a title without a year keeps the line of it. */
  .one > :global(.tile .tt > span) {
    min-height: var(--p-16);
  }

  .between {
    grid-column: 1 / -1;
  }

  .end {
    height: 1px;
  }

  .again {
    display: flex;
    justify-content: center;
    padding-top: var(--p-20);
  }

  .none {
    padding-top: var(--p-120);
  }
</style>
