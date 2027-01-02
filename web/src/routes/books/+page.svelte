<script lang="ts">
  import { onMount } from 'svelte';
  import Icon from '#lib/ui/Icon.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import BookCover from './BookCover.svelte';
  import { page } from '$app/state';
  import { resolve } from '$app/paths';
  import { booksApi, type BookCard } from '#lib/api/books';
  import { settle, loading, recall, remember, keepShown, type Load } from '#lib/state/load';
  import { booksFlag } from '#lib/state/books.svelte';
  import { groupBooks, percent, seriesLine } from '#lib/books-rules';
  import { queryParam, count } from '#lib/format';
  import { t } from '#lib/i18n';

  // Books and audiobooks: every title under its author (or its series). A tap opens the book's page; epub and pdf open in the browser from there.
  const by = $derived(queryParam(page.url, 'view') === 'series' ? 'series' : 'author');
  let view = $state<Load<BookCard[]>>(recall<BookCard[]>('books') ?? loading);
  let denied = $state(false);
  const groups = $derived(view.kind === 'ready' ? groupBooks(view.data, by) : []);
  const total = $derived(view.kind === 'ready' ? view.data.length : 0);

  async function load() {
    const keep = view;
    denied = false;
    if (view.kind !== 'ready') view = loading;
    const r = await settle(() => booksApi.books(), (d) => d.length === 0);
    if (r.kind === 'error' && r.message === t('Das darfst du nicht.')) denied = true;
    view = keepShown(keep, r);
    remember('books', view);
    if (r.kind === 'ready' && !booksFlag.available) void booksFlag.refresh();
  }
  onMount(() => void load());

  const groupName = (g: { title: string; unknown: boolean }) => (g.unknown ? (by === 'author' ? t('Unbekannter Autor') : t('Ohne Reihe')) : g.title);
  const sub = (c: BookCard) => (by === 'author' ? seriesLine(c) : (c.author ?? ''));
  const label = (c: BookCard) => (c.kind === 'audiobook' ? t('Hörbuch öffnen: {title}', { title: c.title }) : t('Buch öffnen: {title}', { title: c.title }));
</script>

<svelte:head><title>{t('Bücher')}</title></svelte:head>

<div class="content pad-top" style="gap: 0">
  <div class="libhead">
    <h1 class="libtitle">{t('Bücher')}</h1>
    {#if view.kind === 'ready'}<span class="libcount">{total === 1 ? t('1 Buch') : t('{n} Bücher', { n: count(total) })}</span>{/if}
  </div>
  <div class="seg" role="group" aria-label={t('Ansicht der Bücher')}>
    <a class="segb" class:on={by === 'author'} aria-current={by === 'author' ? 'page' : undefined} href={resolve('/books')}>{t('Nach Autor')}</a>
    <a class="segb" class:on={by === 'series'} aria-current={by === 'series' ? 'page' : undefined} href="{resolve('/books')}?view=series">{t('Nach Reihe')}</a>
  </div>

  {#if view.kind === 'ready'}
    {#each groups as g (g.key)}
      <section class="group" style:contain-intrinsic-size="auto {Math.ceil(g.cards.length / 2) * 250 + 56}px">
        <h2><span class="gname">{groupName(g)}</span><span class="gcount">{g.cards.length}</span></h2>
        <div class="shelf">
          {#each g.cards as c (c.id)}
            {@const pct = percent(c.progress)}
            <a class="card" href={resolve('/books/[id]', { id: c.id })} aria-label={label(c)}>
              <span class="pic">
                <BookCover book={c} />
                {#if c.kind === 'audiobook'}<span class="kind"><Icon lucide="headphones" role="inline" /></span>{/if}
                {#if c.progress?.finished}<span class="kind done"><Icon name="check" role="badge" /></span>{/if}
                {#if pct !== null}<span class="bar" role="img" aria-label={t('{n} % gehört', { n: pct })}><i style="width: {pct}%"></i></span>{/if}
              </span>
              <b>{c.title}</b>
              {#if sub(c)}<span class="sub">{sub(c)}</span>{/if}
            </a>
          {/each}
        </div>
      </section>
    {/each}
  {:else if denied}
    <div class="state" role="alert">
      <Icon lucide="lock" role="hero" />
      <h1>{t('Keine Berechtigung')}</h1>
      <p>{t('Für dein Konto ist hier nichts freigegeben. Frag den Administrator des Servers.')}</p>
    </div>
  {:else}
    <StateView state={view} retry={load}>
      {#snippet skeleton()}
        <div class="shelf sk-shelf">
          {#each [0.66, 1, 0.66, 0.75, 1, 0.66] as r, n (n)}
            <div class="card"><div class="sk" style:aspect-ratio={r}></div><div class="sk skt"></div></div>
          {/each}
        </div>
      {/snippet}
      {#snippet empty()}
        <div class="state">
          <Icon lucide="book-open" role="hero" />
          <h1>{t('Noch keine Bücher')}</h1>
          <p>{t('Zeig Swiftly den Ordner mit deinen Büchern und Hörbüchern. Es sortiert sie nach Autor und Reihe.')}</p>
          <button class="prim" onclick={load}>{t('Aktualisieren')}</button>
        </div>
      {/snippet}
    </StateView>
  {/if}
</div>

<style>
  .seg {
    display: inline-flex;
    gap: var(--space-hair);
    padding: var(--space-hair);
    margin-top: var(--space-3);
    border-radius: var(--radius-control);
    background: var(--color-surface-control);
    width: fit-content;
  }

  .segb {
    padding: var(--space-snug) var(--space-tight-mid);
    border-radius: var(--radius-field);
    font-size: 13px;
    font-weight: 500;
    color: var(--color-text-secondary);
    transition: background-color 120ms ease-out;
  }

  .segb.on {
    background: var(--color-surface-raised);
    color: var(--color-text-primary);
  }

  .group {
    content-visibility: auto;
    contain-intrinsic-size: auto 400px;
    margin-top: var(--space-6);
  }

  h2 {
    display: flex;
    align-items: baseline;
    gap: var(--space-2);
    margin: 0 0 var(--space-3);
    font-size: 17px;
    font-weight: 600;
    line-height: 24px;
    min-width: 0;
  }

  .gname {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .gcount {
    flex: none;
    font-size: 13px;
    font-weight: 500;
    color: var(--color-text-tertiary);
    font-variant-numeric: tabular-nums;
  }

  .shelf {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(140px, 1fr));
    align-items: start;
    gap: var(--space-5) var(--space-4);
  }

  .card {
    display: grid;
    gap: var(--space-1);
    min-width: 0;
    transition: transform var(--motion-press);
  }

  .card:active {
    transform: scale(0.98);
  }

  .pic {
    position: relative;
    display: block;
    margin-bottom: var(--space-1);
  }

  b {
    font-size: 14px;
    font-weight: 500;
    line-height: 1.3;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    overflow-wrap: anywhere;
  }

  .sub {
    font-size: 13px;
    line-height: 1.3;
    color: var(--color-text-tertiary);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .kind {
    position: absolute;
    left: 6px;
    bottom: 10px;
    display: grid;
    place-items: center;
    width: 24px;
    height: 24px;
    border-radius: var(--radius-pill);
    color: var(--color-text-primary);
    background: color-mix(in srgb, var(--color-surface-base) 70%, transparent);
  }

  .kind.done {
    left: auto;
    right: 6px;
  }

  .bar {
    position: absolute;
    left: 6px;
    right: 6px;
    bottom: 5px;
    height: 3px;
    border-radius: var(--radius-pill);
    background: color-mix(in srgb, var(--color-surface-base) 60%, transparent);
    overflow: hidden;
  }

  .bar i {
    display: block;
    height: 100%;
    background: var(--color-text-primary);
  }

  .sk-shelf {
    margin-top: var(--space-6);
  }

  .sk-shelf .sk {
    width: 100%;
  }

  .skt {
    height: 14px;
    margin-top: var(--space-2);
    width: 70%;
  }

  @media (hover: hover) and (pointer: fine) {
    .card:hover .pic {
      filter: brightness(1.08);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .card:active {
      transform: none;
    }
  }
</style>
