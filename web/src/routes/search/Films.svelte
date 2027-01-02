<script lang="ts">
  import { page } from '$app/state';
  import { replaceState } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { onDestroy, untrack } from 'svelte';
  import Btn from '#lib/parts/Btn.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';
  import Glow from '#lib/ui/Glow.svelte';
  import OutTile from '#lib/ui/OutTile.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import Tile from '#lib/ui/Tile.svelte';
  import People from '#lib/title/People.svelte';
  import { v1 } from '#lib/api/client';
  import type { DiscoverCard, FoundPerson, Item, PersonFilms } from '#lib/api/types';
  import { count, queryParam } from '#lib/format';
  import { episodeCode, type SeriesRef } from '#lib/home-rules';
  import { t } from '#lib/i18n';
  import { filmsOf, hereToo, nameFits, newestFirst, notHere, sameName } from '#lib/outside-person';
  import { createLiveSearch, type SearchView } from '#lib/state/live-search';
  import type { Load } from '#lib/state/load';
  import { news } from '#lib/state/library-news.svelte';
  import { requestsFlag } from '#lib/state/requests.svelte';
  import { search } from '#lib/state/search.svelte';

  // The field stands in the bar at the top; on a phone the page carries it.
  /** `films`: of the person whose name was typed; `cards`, `strangers` and `theirs` are not on the server (titles by name, people, titles of the person). */
  type Hits = { /** the catalogue did not answer */ down?: boolean; movies: Item[]; shows: Item[]; episodes: Item[]; series: Record<string, SeriesRef>; people: { id: string; name: string; imageTag?: string; tmdbId?: number }[]; films: { name: string; own: Item[]; also: DiscoverCard[] }; cards: DiscoverCard[]; strangers: FoundPerson[]; theirs: { name: string; list: DiscoverCard[] } };
  let view = $state<SearchView<Hits>>({ kind: 'idle' });
  if (!search.text) search.text = queryParam(page.url, 'q');
  const q = $derived(search.text.trim());

  /** Of a person's titles outside the server that many; the page of the person has all of them. */
  const THEIRS = 20;
  // Typing on must not ask for the same person again: the server gives one person 30 lookups a minute.
  const known: Record<number, PersonFilms> = {};
  const filmsOutside = async (id: number, signal: AbortSignal): Promise<DiscoverCard[]> => filmsOf((known[id] ??= await v1.discoverPerson(id, signal)));

  // Library and outside catalogue (only when requests are set up) in one result; the catalogue failing or being slow never hides the library.
  // Is it a person's name, their titles follow: those here, then those outside (one lookup more, only when somebody fits).
  async function find(text: string, signal: AbortSignal, part: (d: Hits) => void): Promise<Hits> {
    const [r, rights] = await Promise.all([v1.search(text, signal), requestsFlag.enabled ? v1.rights().catch(() => null) : null]);
    const none = { results: [] as DiscoverCard[], people: [] as FoundPerson[] };
    let down = false;
    const outside = requestsFlag.enabled && rights?.request ? v1.discoverSearch(text, signal).catch(() => ((down = true), none)) : none;
    const star = r.people.find((p) => nameFits(text, p.name));
    const credits = star ? v1.person(star.id).then((p) => newestFirst(p.credits), () => []) : [];
    // An episode names its series.
    const series = r.episodeSeries ?? {};
    const own: Hits = { movies: r.movies, shows: r.series, episodes: r.episodes, series, people: r.people, films: { name: '', own: [], also: [] }, cards: [], strangers: [], theirs: { name: '', list: [] } };
    part(own);
    const named = [...r.movies, ...r.series];
    const films = (await credits).filter((i) => !named.some((x) => x.id === i.id));
    if (star) own.films = { name: star.name, own: films, also: [] };
    part({ ...own });
    const out = await outside;
    const cards = out.results.filter((c) => !c.inLibrary);
    const twin = (f: FoundPerson, p: { name: string; tmdbId?: number }) => (p.tmdbId ? p.tmdbId === f.id : sameName(p.name, f.name));
    const strangers = out.people.filter((f) => !r.people.some((p) => twin(f, p)));
    // The person of the library when there is one, else the best known of that name.
    const meant = (star && out.people.find((f) => twin(f, star))) ?? (star?.tmdbId ? { id: star.tmdbId, name: star.name } : out.people[0]);
    const all: Hits = { ...own, cards, strangers, down };
    if (!meant || !rights?.request) return all;
    part(all);
    const listed = (c: DiscoverCard) => cards.some((x) => x.kind === c.kind && x.tmdbId === c.tmdbId);
    const more = await filmsOutside(meant.id, signal).catch(() => []);
    const here = [...named, ...films];
    return { ...all, films: { name: own.films.name || meant.name, own: films, also: hereToo(more, here) }, theirs: { name: meant.name, list: notHere(more, here).filter((c) => !listed(c)).slice(0, THEIRS) } };
  }
  const here = (d: Hits) => d.movies.length + d.shows.length + d.episodes.length + d.people.length + d.films.own.length + d.films.also.length;
  const away = (d: Hits) => d.cards.length + d.strangers.length + d.theirs.list.length;

  // Typing pauses -> one lookup. The address follows the pause (replaceState: no navigation, no remount, no history entry per word).
  const live = createLiveSearch<Hits>({
    keep: 'search',
    run: find,
    isEmpty: (d) => !here(d) && !away(d) && !d.down,
    onView: (v) => (view = v),
    onPause: (text) => {
      replaceState(`${resolve('/search')}?q=${encodeURIComponent(text)}`, page.state);
    }
  });
  // Before the page is drawn: on the way back from a title the answer is part of the first picture, and the place on the page is found again.
  $effect.pre(() => {
    const word = q;
    untrack(() => live.input(word));
  });
  onDestroy(live.dispose);

  // StateView draws every state except results; idle shows the last words or the hint through its `empty` slot.
  const stateOf = (v: SearchView<Hits>): Exclude<Load<unknown>, { kind: 'ready' }> => (v.kind === 'idle' || v.kind === 'empty' || v.kind === 'results' ? { kind: 'empty' } : v);

  // What is on screen: the answer, or the last answer while the next one loads.
  const found = $derived(view.kind === 'results' ? view.data : view.kind === 'loading' ? view.previous : null);
  // A title that was deleted goes at once; then the word is looked up again.
  const shown = $derived(found && { ...found, movies: news.still(found.movies), shows: news.still(found.shows), episodes: news.still(found.episodes) });
  let heard = news.rev;
  $effect(() => {
    if (news.rev === heard) return;
    heard = news.rev;
    if (found && shown && here(found) !== here(shown)) live.retry();
  });
  // "Pepper&Carrot · S1 · F4"
  const place = (i: Item, d: Hits) => [d.series[i.id]?.title, episodeCode(i)].filter(Boolean).join(' · ');

  let field: HTMLInputElement | undefined = $state();
  function submit(e: SubmitEvent) {
    e.preventDefault();
    search.remember();
    field?.blur(); // the keyboard makes room for the results
  }
  function clear() {
    search.text = '';
    if (field?.offsetParent) field.focus({ preventScroll: true });
  }
  // A result that is opened makes its word one of the last ones.
  const opened = (e: MouseEvent) => void ((e.target as Element).closest('a') && search.remember());
</script>

<svelte:head><title>{t('Suche')} · Swiftly</title></svelte:head>

{#snippet grid(name: string, list: Item[])}
  {#if list.length}
    <h3 class="group">{name}</h3>
    <div class="pgrid">{#each list as i (i.id)}<Tile item={i} />{/each}</div>
  {/if}
{/snippet}

{#snippet outside(list: DiscoverCard[])}{#each list as c (`${c.kind}${c.tmdbId}`)}<OutTile title={c} here={c.inLibrary} request={c.request} />{/each}{/snippet}

<Glow hue={49} />
<div class="content pad-top barrow" style="gap: 0">
  <h1 class="libtitle home">{t('Suche')}</h1>
  <form class="infield" role="search" onsubmit={submit}>
    <label class="s-search s-glass">
      <Sign n="mag" />
      <input bind:this={field} type="search" bind:value={search.text} placeholder={t('Filme, Serien und Folgen')} aria-label={t('Suchen')} enterkeyhint="search" autocomplete="off" />
      <button type="button" aria-label={t('Suche leeren')} onclick={clear}><Sign n="clear" /></button>
    </label>
  </form>
  {#if shown}
    {@const d = shown}
    {@const n = here(d)}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="found" class:stale={view.kind === 'loading'} aria-busy={view.kind === 'loading'} onclick={opened}>
      {#if n}
        <div class="s-res"><h2>{t('Auf deinem Server')}</h2><small>{count(n)}</small></div>
        {@render grid(t('Filme'), d.movies)}
        {@render grid(t('Serien'), d.shows)}
        {#if d.episodes.length}
          <h3 class="group">{t('Folgen')}</h3>
          <div class="track land wrap">{#each d.episodes as i (i.id)}<Tile item={i} shape="land" sub={place(i, d)} />{/each}</div>
        {/if}
        {#if d.people.length}
          <h3 class="group">{t('Personen')}</h3>
          <div class="track folks"><People people={d.people.map((p) => ({ ...p, kind: '', key: p.id }))} /></div>
        {/if}
        {#if d.films.own.length || d.films.also.length}
          <h3 class="group">{d.films.name}</h3>
          <div class="pgrid">{#each d.films.own as i (i.id)}<Tile item={i} />{/each}{@render outside(d.films.also)}</div>
        {/if}
      {/if}
      {#if away(d)}
        <div class="s-res" class:s-more={n > 0}><h2>{t('Nicht auf deinem Server')}</h2><small>{count(away(d))}</small></div>
        {#if d.cards.length}<div class="pgrid">{@render outside(d.cards)}</div>{/if}
        {#if d.strangers.length}
          <h3 class="group">{t('Personen')}</h3>
          <div class="track folks"><People people={d.strangers.map((p) => ({ id: String(p.id), name: p.name, profile: p.profile, outside: true, kind: '', key: String(p.id) }))} /></div>
        {/if}
        {#if d.theirs.list.length}
          <h3 class="group">{d.theirs.name}</h3>
          <div class="pgrid">{@render outside(d.theirs.list)}</div>
        {/if}
      {:else if d.down && view.kind === 'results'}
        <p class="s-hint">{n ? '' : t('Auf deinem Server gibt es dazu nichts.')} {t('Was nicht auf deinem Server ist, lässt sich gerade nicht suchen. Versuch es später noch mal.')}</p>
      {/if}
    </div>
  {:else}
    <StateView state={stateOf(view)} retry={() => live.retry()}>
      {#snippet skeleton()}
        <div class="pgrid">
          {#each Array(6) as _, n (n)}<div class="tile"><div class="sk pic"></div><div class="sk" style="width: 60%; height: 12px"></div></div>{/each}
        </div>
      {/snippet}
      {#snippet empty()}
        {#if view.kind === 'empty'}
          <State n="search" title={t('Nichts gefunden')} text={t('Für „{word}“ gibt es hier nichts.', { word: q })}>
            {#snippet ways()}<Btn kind="side" compact onclick={clear}>{t('Suche leeren')}</Btn>{/snippet}
          </State>
        {:else if q}
          <!-- the pause before the first lookup -->
        {:else if search.recent.length}
          <div class="s-res"><h2>{t('Zuletzt gesucht')}</h2><Btn kind="word" quiet onclick={() => search.keep([])}>{t('Leeren')}</Btn></div>
          <div class="s-lrows last">
            {#each search.recent as w (w)}
              <div class="s-lrow s-c s-short"><button type="button" onclick={() => (search.text = w)}><Sign n="hist" /><span>{w}</span></button></div>
            {/each}
          </div>
        {:else}
          <State n="search" title={t('Filme, Serien und Folgen durchsuchen')} />
        {/if}
      {/snippet}
    </StateView>
  {/if}
</div>

<style>
  .s-hint {
    font-size: var(--p-15);
    line-height: var(--p-21);
    color: var(--color-text-secondary);
  }

  .infield {
    display: none;
  }

  .found {
    transition: opacity var(--time-quick);
  }

  /* The last answer stays until the next one arrives; only a light dim says a new one is coming. */
  .found.stale {
    opacity: 0.55;
  }

  .group {
    margin: var(--p-28) 0 calc(-1 * var(--p-8));
    font-size: var(--p-17);
    font-weight: 600;
    line-height: var(--p-21);
  }

  .last {
    padding-top: var(--p-8);
  }

  .last span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  @media (min-width: 760px) {
    .wrap {
      flex-wrap: wrap;
      gap: var(--p-24) var(--p-12);
    }
  }

  @media (max-width: 759px) {
    .infield {
      display: block;
      padding-bottom: var(--p-20);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .found {
      transition: none;
    }
  }
</style>
