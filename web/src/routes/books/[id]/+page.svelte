<script lang="ts">
  import { onMount } from 'svelte';
  import Icon from '#lib/ui/Icon.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import BookCover from '../BookCover.svelte';
  import BookPlayer from '../BookPlayer.svelte';
  import { page } from '$app/state';
  import { resolve } from '$app/paths';
  import { ApiError } from '#lib/api/client';
  import { booksApi, type BookCard, type BookDetail } from '#lib/api/books';
  import { settle, loading, recall, remember, type Load } from '#lib/state/load';
  import { music } from '#lib/state/music-player.svelte';
  import { chapterIndexAt, chaptersOf, partTracks, placeOf, resumeFrom, seriesLine, totalMs, percent } from '#lib/books-rules';
  import { clock } from '#lib/music-rules';
  import { duration } from '#lib/format';
  import { t } from '#lib/i18n';

  // One book: cover, who wrote and who read it, the chapters. An audiobook plays in the one music player (book mode); epub and pdf open in the browser.
  type Data = { card: BookCard; d: BookDetail };
  const id = $derived(page.params.id ?? '');
  let view = $state<Load<Data>>(loading);

  const fetchData = (bookId: string): Promise<Data> => booksApi.book(bookId);
  let problem = $state('');
  async function load() {
    const key = id;
    const r = await settle(() => fetchData(key));
    if (key !== id) return;
    // a failed refresh never replaces what is shown
    if ((r.kind === 'error' || r.kind === 'offline') && view.kind === 'ready') return;
    view = r;
    remember(`book:${key}`, view);
  }
  $effect(() => {
    const key = id;
    view = recall<Data>(`book:${key}`) ?? loading;
    void load();
  });
  onMount(() => {
    // a book that finishes (or is paused) elsewhere moved its place: refresh the share when the page comes back
    const vis = () => document.visibilityState === 'visible' && void load();
    document.addEventListener('visibilitychange', vis);
    return () => document.removeEventListener('visibilitychange', vis);
  });

  const active = $derived(music.book?.id === id);
  const chapters = (d: BookDetail) => chaptersOf(d);

  async function play(data: Data, from: number) {
    const { card, d } = data;
    problem = '';
    try {
      const urls = await booksApi.play(card.id);
      music.playBook({ id: card.id, title: card.title, author: card.author, parts: d.parts, chapters: chapters(d), totalMs: totalMs(d.parts), urls }, partTracks(card, d.parts), from);
    } catch (e) {
      problem = e instanceof ApiError && e.status === 403 ? t('Dein Konto darf keine Dateien laden.') : t('Das Hörbuch lässt sich gerade nicht laden.');
    }
  }
  // e-book: the window opens at once (a tap), the signed address follows
  async function openFile(id: string) {
    problem = '';
    const w = window.open('', '_blank');
    try {
      const urls = Object.values(await booksApi.play(id));
      if (!urls[0]) throw new Error('no file');
      if (w) w.location.href = new URL(urls[0], location.href).href;
      else location.href = urls[0];
    } catch (e) {
      w?.close();
      problem = e instanceof ApiError && e.status === 403 ? t('Dein Konto darf keine Dateien laden.') : t('Die Datei lässt sich gerade nicht laden.');
    }
  }
  function openChapter(data: Data, startMs: number) {
    if (active) music.seekBook(startMs);
    else play(data, startMs);
  }
  const fmt = (d: BookDetail) => (d.format === 'audio' ? t('Hörbuch') : d.format.toUpperCase());
</script>

<svelte:head><title>{view.kind === 'ready' ? view.data.card.title : t('Bücher')}</title></svelte:head>

<div class="content pad-top" style="gap: 0">
  <a class="crumb" href={resolve('/books')}><Icon lucide="chevron-left" role="inline" />{t('Zurück zu den Büchern')}</a>

  {#if view.kind === 'ready'}
    {@const { card, d } = view.data}
    {@const total = totalMs(d.parts)}
    {@const ch = chapters(d)}
    {@const here = active ? chapterIndexAt(ch, music.bookMs) : -1}
    {@const resume = resumeFrom(card.progress, total)}
    {@const pct = percent(card.progress)}
    <div class="bkhead">
      <div class="pic"><BookCover book={card} width={640} eager /></div>
      <div class="bkinfo">
        <h1>{card.title}</h1>
        {#if card.author}<p class="by">{card.author}</p>{/if}
        {#if seriesLine(card)}<p class="line">{seriesLine(card)}</p>{/if}
        {#if d.narrator}<p class="line">{t('Gelesen von {name}', { name: d.narrator })}</p>{/if}
        <p class="facts">
          <span class="chip">{fmt(d)}</span>
          {#if d.year}<span>{d.year}</span>{/if}
          {#if total > 0}<span>{duration(total)}</span>{/if}
          {#if card.progress?.finished}<span>{t('Fertig gehört')}</span>{:else if pct !== null}<span>{t('{n} % gehört', { n: pct })}</span>{/if}
        </p>
      </div>
    <div class="bkact">
      {#if d.format === 'audio'}
        {#if d.parts.length === 0}
          <p class="note">{t('Dieses Hörbuch hat keine Audiodatei.')}</p>
        {:else if active}
          <BookPlayer />
        {:else}
          <button class="prim" onclick={() => play({ card, d }, resume)}>
            <Icon lucide="play" role="action" filled />{resume > 0 ? t('Weiterhören') : t('Hören')}
          </button>
          {#if resume > 0}
            <button class="again" onclick={() => play({ card, d }, 0)}>{t('Von vorn')}</button>
            <span class="at">{t('Weiterhören bei {time}', { time: clock(placeOf(card.progress, total)) })}</span>
          {/if}
        {/if}
      {:else if d.format === 'epub'}
        <!-- No browser shows epub itself; a button would only download the file (the browser offers no downloads). -->
        <p class="note">{t('Ein epub-Buch zeigt der Browser nicht an. Öffne es in einer E-Book-App.')}</p>
      {:else if d.downloadAllowed}
        <button class="prim" onclick={() => void openFile(card.id)}><Icon lucide="book-open" role="action" />{t('Im Browser öffnen')}</button>
      {:else}
        <p class="note">{t('Dein Konto darf keine Dateien laden.')}</p>
      {/if}
    </div>
      {#if problem}<p class="note" role="alert">{problem}</p>{/if}
    </div>

    {#if d.description}
      <h2>{t('Beschreibung')}</h2>
      <p class="desc">{d.description}</p>
    {/if}

    {#if ch.length > 0}
      <h2>{t('Kapitel')} <span class="gcount">{ch.length}</span></h2>
      <ol class="chapters">
        {#each ch as c, n (n)}
          <li>
            <button class="chap" class:on={n === here} aria-current={n === here ? 'true' : undefined} aria-label={t('Kapitel abspielen: {title}', { title: c.title })} onclick={() => openChapter({ card, d }, c.startMs)}>
              <span class="num">{n + 1}</span>
              <span class="ct">{c.title}</span>
              <span class="cs">{clock(c.startMs)}</span>
            </button>
          </li>
        {/each}
      </ol>
    {/if}
  {:else}
    <StateView state={view} retry={load}>
      {#snippet skeleton()}
        <div class="bkhead">
          <div class="pic"><div class="sk" style="aspect-ratio: 2 / 3"></div></div>
          <div class="bkinfo">
            <div class="sk sk-h"></div>
            <div class="sk sk-l"></div>
            <div class="sk sk-l short"></div>
          </div>
        </div>
      {/snippet}
    </StateView>
  {/if}
</div>

<style>
  .crumb {
    display: inline-flex;
    align-items: center;
    gap: var(--space-1);
    align-self: flex-start;
    height: 44px;
    color: var(--color-text-secondary);
    font-size: 14px;
  }

  .bkhead,
  .desc,
  .chapters,
  h2,
  .crumb {
    flex: none;
  }

  .bkhead {
    display: grid;
    grid-template-columns: minmax(0, 120px) minmax(0, 1fr);
    gap: var(--space-4);
    margin-top: var(--space-2);
    align-items: start;
  }

  .pic {
    width: 100%;
  }

  .bkinfo {
    min-width: 0;
    display: grid;
    gap: var(--space-1);
    align-content: start;
  }

  h1 {
    margin: 0;
    font-size: 22px;
    font-weight: 700;
    letter-spacing: -0.4px;
    line-height: 1.2;
    overflow-wrap: anywhere;
  }

  .by {
    margin: 0;
    font-size: 16px;
    color: var(--color-text-primary);
    overflow-wrap: anywhere;
  }

  .line {
    margin: 0;
    font-size: 14px;
    color: var(--color-text-secondary);
    overflow-wrap: anywhere;
  }

  .facts {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    margin: var(--space-2) 0 0;
    font-size: 13px;
    color: var(--color-text-tertiary);
    font-variant-numeric: tabular-nums;
  }

  .chip {
    padding: var(--space-hair) var(--space-2);
    border-radius: var(--radius-key);
    background: var(--color-surface-control);
    color: var(--color-text-secondary);
    font-size: 12px;
    font-weight: 600;
  }

  .bkact {
    grid-column: 1 / -1;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-3);
    margin-top: var(--space-3);
    min-height: 56px;
  }

  .bkact :global(.prim) {
    width: auto;
    min-width: 160px;
  }

  .again {
    height: var(--size-play-height);
    padding: 0 var(--space-4);
    border-radius: var(--radius-corner);
    background: var(--color-surface-control);
    font-size: 15px;
    font-weight: 500;
    transition: transform var(--motion-press);
  }

  .again:active {
    transform: scale(0.97);
  }

  .at,
  .note {
    margin: 0;
    font-size: 13px;
    color: var(--color-text-tertiary);
    font-variant-numeric: tabular-nums;
  }

  h2 {
    display: flex;
    align-items: baseline;
    gap: var(--space-2);
    margin: var(--space-8) 0 var(--space-3);
    font-size: 17px;
    font-weight: 600;
  }

  .gcount {
    font-size: 13px;
    font-weight: 500;
    color: var(--color-text-tertiary);
  }

  .desc {
    margin: 0;
    max-width: 640px;
    font-size: 15px;
    line-height: 1.55;
    color: var(--color-text-secondary);
    overflow-wrap: anywhere;
  }

  .chapters {
    list-style: none;
    margin: 0;
    padding: 0;
    max-width: 640px;
  }

  .chap {
    display: grid;
    grid-template-columns: 28px minmax(0, 1fr) auto;
    align-items: center;
    gap: var(--space-3);
    width: 100%;
    min-height: var(--size-tap);
    padding: var(--space-2) var(--space-3);
    border-radius: var(--radius-small);
    text-align: left;
    transition:
      background-color 120ms ease-out,
      transform var(--motion-press);
  }

  .chap:active {
    background: var(--color-surface-pressed);
    transform: scale(0.99);
  }

  .chap.on {
    background: var(--color-surface-control);
  }

  .chap.on .ct {
    font-weight: 600;
  }

  .num,
  .cs {
    font-size: 13px;
    color: var(--color-text-tertiary);
    font-variant-numeric: tabular-nums;
  }

  .ct {
    font-size: 15px;
    line-height: 1.35;
    overflow-wrap: anywhere;
  }

  .sk-h {
    height: 26px;
    width: 80%;
  }

  .sk-l {
    height: 16px;
    width: 55%;
  }

  .sk-l.short {
    width: 35%;
  }

  @media (hover: hover) and (pointer: fine) {
    .chap:hover {
      background: var(--color-surface-control);
    }
  }

  @media (min-width: 700px) {
    .bkhead {
      grid-template-columns: 260px minmax(0, 1fr);
      gap: var(--space-8);
    }

    .bkact {
      grid-column: 2;
      margin-top: 0;
    }

    h1 {
      font-size: 32px;
      letter-spacing: -0.6px;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .again:active,
    .chap:active {
      transform: none;
    }
  }
</style>
