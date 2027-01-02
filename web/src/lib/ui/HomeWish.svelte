<script lang="ts">
  import { slide } from 'svelte/transition';
  import { resolve } from '$app/paths';
  import { v1 } from '../api/client';
  import { errorText } from '../api/error-text';
  import { t } from '../i18n';
  import Btn from '../parts/Btn.svelte';
  import Cell from '../parts/Cell.svelte';
  import Sign from '../parts/Sign.svelte';
  import { toast } from '../parts/toast';
  import { homeWish } from '../state/home-wish.svelte';
  import { play } from '../title-menu';
  import AskedCard from './AskedCard.svelte';
  import { poster } from './poster';
  import Rail from './Rail.svelte';

  // What requests add to the start page, as in the Player (SeerrHomeBlock.swift): "… ist da" with the line of a manager,
  // and the row of what is under way: one's own requests, for who manages them everybody's. With nothing to say nothing is drawn.
  let { part }: { part: 'arrived' | 'mine' } = $props();

  const cards = $derived(homeWish.arrivals);
  const waits = $derived(homeWish.attention);
  let wide = $state(false);
  // Several cards lie on each other until somebody opens them.
  const open = $derived(wide || cards.length === 1);
  const stay = matchMedia('(prefers-reduced-motion: reduce)').matches;
  let busy = $state('');

  async function start(id: string, itemId: string) {
    if (busy) return;
    busy = id;
    try {
      await play(await v1.item(itemId));
    } catch (e) {
      toast(errorText(e), 'warn');
    } finally {
      busy = '';
    }
  }
  /** The title and the words around it apart: a long title is cut, "ist da" never. */
  const said = (title: string) =>
    t('{title} ist da', { title: '\n' })
      .split(/(\n)/)
      .map((w) => (w === '\n' ? title : w.trim()))
      .filter(Boolean);
  function lead(e: MouseEvent) {
    if (open) return;
    e.preventDefault();
    wide = true;
  }
  function away(id: string) {
    if (cards.length <= 2) wide = false;
    void homeWish.close(id);
  }
</script>

{#snippet count(n: number)}<span class="count">{n}</span>{/snippet}

{#if part === 'arrived' && (cards.length || waits)}
  <section class="rail here" aria-label={cards.length ? t('Anfrage ist da') : t('Wartet auf dich')} transition:slide={{ duration: stay ? 0 : 250 }}>
    {#if cards.length}
      <div class="deck" class:open style:--n={cards.length}>
        {#each cards as r, i (r.id)}
          <article class="s-card s-c card" style:--i={i} style:--b={Math.min(i, 2)} class:deep={i > 2} inert={!open && i > 0}>
            <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
            <a href={resolve('/item/[id]', { id: r.itemId! })} aria-label={open ? undefined : t('Alle Meldungen anzeigen')} onclick={lead}>
              <span class="pic s-c" use:poster={r.poster}></span>
              <span class="tx">
                <b>{#each said(r.title) as w, k (k)}<span class:name={w === r.title}>{w}</span>{' '}{/each}</b>
                <small>{t('Deine Anfrage')}{#if !open && i === 0}{@render count(cards.length)}{/if}</small>
              </span>
            </a>
            <Btn kind="side" compact n="play" busy={busy === r.id} aria-label={t('{title} abspielen', { title: r.title })} onclick={() => void start(r.id, r.itemId!)}>{t('Abspielen')}</Btn>
            <button type="button" class="x s-press" aria-label={t('Ausblenden')} title={t('Ausblenden')} onclick={() => away(r.id)}><Sign n="close" /></button>
          </article>
        {/each}
      </div>
      {#if wide && cards.length > 1}<div class="less"><Btn kind="side" compact onclick={() => (wide = false)}>{t('Weniger anzeigen')}</Btn></div>{/if}
    {/if}
    {#if waits}
      <div class="s-card s-c waits"><Cell n="clock" title={t('Wartet auf dich')} sub={waits.text} href={homeWish.leads === 'requests' ? resolve('/requests') : resolve('/issues')} end="go">{#snippet tail()}{@render count(waits.count)}{/snippet}</Cell></div>
    {/if}
  </section>
{:else if part === 'mine' && homeWish.rail.length}
  <Rail title={homeWish.others ? t('Anfragen') : t('Meine Anfragen')} shape="land">{#each homeWish.rail as card (card.key)}<AskedCard {card} names={homeWish.others} />{/each}</Rail>
{/if}

<style>
  .here {
    display: grid;
    gap: var(--p-12);
    width: calc(2 * var(--p-341) + var(--p-12));
    max-width: 100%;
  }

  /* Closed: the first card, two more look out below it. Open: a list. Every card is the same in both. */
  .deck {
    --h: var(--p-84);
    --gap: var(--p-8);

    display: grid;
    height: calc(var(--h) + min(var(--n) - 1, 2) * var(--p-12));
    transition: height var(--time-select) var(--ease-spring);
  }

  .deck.open {
    height: calc(var(--n) * (var(--h) + var(--gap)) - var(--gap));
  }

  .card {
    --r: var(--r-l);

    grid-area: 1 / 1;
    display: flex;
    align-items: center;
    gap: var(--p-12);
    height: var(--h);
    padding: 0 var(--p-6) 0 var(--p-12);
    transform: translateY(calc(var(--b) * var(--p-12))) scale(calc(1 - var(--b) * 0.05));
    transform-origin: bottom;
    z-index: calc(9 - var(--i));
    transition:
      transform var(--time-select) var(--ease-spring),
      opacity var(--time-quick);
  }

  .open .card {
    transform: translateY(calc(var(--i) * (var(--h) + var(--gap))));
  }

  .deck:not(.open) .deep,
  .deck:not(.open) .card[inert] > :global(*) {
    visibility: hidden;
  }

  /* The edge that tells the cards of a closed stack apart. */
  .deck:not(.open) .card {
    outline: 1px solid var(--color-line-hair);
    outline-offset: -1px;
  }

  .card a {
    flex: 1;
    display: flex;
    align-items: center;
    gap: var(--p-12);
    min-width: 0;
    height: 100%;
  }

  .pic {
    --r: var(--r-s);

    flex: none;
    width: var(--p-40);
    height: var(--p-60);
    background: var(--color-surface-raised) center / cover;
  }

  .tx {
    min-width: 0;
  }

  .tx b {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--p-4);
    font-size: var(--p-15);
    font-weight: 600;
    line-height: var(--p-18);
  }

  .name {
    display: -webkit-box;
    max-width: 100%;
    overflow: hidden;
    overflow-wrap: anywhere;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
  }

  .tx small {
    display: flex;
    align-items: center;
    gap: var(--p-6);
    margin-top: var(--p-2);
    font-size: var(--p-13);
    line-height: var(--p-16);
    white-space: nowrap;
    color: var(--color-text-tertiary);
  }

  .count {
    flex: none;
    min-width: var(--p-20);
    padding: 0 var(--p-6);
    border-radius: var(--radius-pill);
    background: var(--color-status-warning);
    font-size: var(--p-13);
    font-weight: 600;
    line-height: var(--p-20);
    text-align: center;
    color: var(--color-text-on-primary);
    font-variant-numeric: tabular-nums;
  }

  /* How many lie on each other. */
  .card .count {
    min-width: 0;
    background: var(--color-surface-raised);
    font-size: var(--p-12);
    line-height: var(--p-16);
    color: var(--color-text-secondary);
  }

  .x {
    --s: var(--p-16);

    flex: none;
    display: grid;
    place-items: center;
    width: var(--p-44);
    height: var(--p-44);
    color: var(--color-text-secondary);
  }

  .less {
    display: grid;
    justify-items: center;
  }

  /* As on the Player's card: the way to close it in the corner, "Abspielen" below it, so the title keeps its room. */
  @media (max-width: 759px) {
    .card {
      padding-right: var(--p-12);
    }

    .card > :global(.s-side-btn) {
      --r: var(--r-row);
      --s: var(--p-14);

      position: relative;
      align-self: end;
      height: var(--p-32);
      margin-bottom: var(--p-12);
      padding: 0 var(--p-12);
      gap: var(--p-6);
      font-size: var(--p-13);
    }

    /* Drawn low, 44 to hit. */
    .card > :global(.s-side-btn)::after {
      content: '';
      position: absolute;
      inset: 0 calc(-1 * var(--p-12)) calc(-1 * var(--p-12));
    }

    .x {
      position: absolute;
      top: 0;
      right: 0;
      height: var(--p-40);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .deck,
    .card {
      transition: none;
    }
  }
</style>
