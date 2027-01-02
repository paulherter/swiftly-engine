<script lang="ts">
  import { resolve } from '$app/paths';
  import type { Item, SeasonEpisode } from '../api/types';
  import { uniqueById } from '../detail-rules';
  import { duration, progress } from '../format';
  import { hasPicture } from '../home-rules';
  import { lang, t } from '../i18n';
  import { hold } from '../parts/hold';
  import Sign from '../parts/Sign.svelte';
  import { placeMs, placeRunMs } from '../player/logic';
  import { marks } from '../state/marks.svelte';
  import Art from '../ui/Art.svelte';
  import { poster } from '../ui/poster';
  import { inOrder } from './season-list';

  // The episodes of a season in two columns (EpisodesRowsLayout.swift). While `chosen` is a list a press picks instead of playing.
  // `away`: the episodes that are not here, of a whole season or between the others. They are only looked at, a press on one does nothing.
  type Props = { items?: Item[]; away?: SeasonEpisode[]; chosen?: string[] | null; pick?: (id: string) => void; menu?: (el: HTMLElement, e: Item) => void };
  let { items = [], away = [], chosen = null, pick, menu }: Props = $props();
  const rows = $derived(inOrder(uniqueById(items), away));
  /** Until it is out an episode has a day instead of a length; between others it says that it is missing. */
  const about = (e: SeasonEpisode) => {
    const day = e.airDate ? new Date(`${e.airDate}T00:00`) : null;
    return day && day.getTime() > Date.now() ? day.toLocaleDateString(lang, { day: 'numeric', month: 'long', year: 'numeric' }) : items.length ? t('Fehlt') : duration((e.runtimeMinutes ?? 0) * 60_000);
  };
  const row = (e: Item) => {
    const ud = marks.of(e);
    const at = placeMs(ud);
    const done = !!ud?.played && !at;
    const run = at ? placeRunMs({ ...e, userData: ud }) : e.runtimeMs;
    return { done, part: done || !at ? null : progress(at, run), time: at && !done && run ? t('Noch {time}', { time: duration(Math.max(0, run - at)) }) : duration(e.runtimeMs) };
  };
</script>

{#snippet inner(e: Item)}
  {@const r = row(e)}
  {@const on = chosen?.includes(e.id)}
  <span class="pic s-c">
    <Art has={hasPicture(e.images, 'primary')} symbol="tv" id={e.id} kind="primary" width={320} of={e} color={e.image?.color} />
    {#if r.part !== null}<span class="bar"><i style="transform: scaleX({r.part / 100})"></i></span>{/if}
    {#if chosen}<span class="s-badge s-c pickb" class:on><Sign n={on ? 'checkC' : 'circle'} /></span>{:else if r.done}<span class="s-badge s-c"><Sign n="tick" /></span>{/if}
  </span>
  {@render words(e.episodeNumber, e.title, r.time, e.overview)}
{/snippet}
{#snippet words(number: number | undefined, title: string, time: string, text: string | undefined)}
  <span class="ept">
    <b>{number ? `${number}. ` : ''}{title}</b>
    {#if time}<span>{time}</span>{/if}
    {#if text}<span class="o">{text}</span>{/if}
  </span>
{/snippet}

<div class="epg">
  {#each rows as p (p.key)}
    {@const e = p.item}
    {#if !e}
      {@const a = p.away!}
      <div class="ep">
        <span class="pic s-c" use:poster={{ path: a.still, size: 'still' }}><Art has={false} symbol="tv" id="" kind="primary" width={320} /></span>
        {@render words(a.number, a.title, about(a), a.overview)}
      </div>
    {:else if chosen}
      <button class="ep" id="ep-{e.id}" type="button" aria-pressed={chosen.includes(e.id)} aria-label={t('Folge wählen: {name}', { name: e.title })} onclick={() => pick?.(e.id)}>{@render inner(e)}</button>
    {:else}
      <a class="ep" id="ep-{e.id}" href={resolve('/play/[id]', { id: e.id })} aria-label="{t('Abspielen')}: {e.title}" use:hold={(el) => menu?.(el, e)}>{@render inner(e)}</a>
    {/if}
  {/each}
</div>

<style>
  .epg {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, var(--p-334)));
    gap: 0 var(--p-32);
  }

  .ep {
    display: flex;
    align-items: flex-start;
    gap: var(--p-12);
    padding: var(--p-14) 0;
    text-align: left;
    transition: transform var(--time-press) var(--ease-spring);
    -webkit-touch-callout: none;
  }

  :is(a, button).ep:active {
    transform: scale(0.98);
    transition-duration: 0s;
  }

  .ep .pic {
    --r: var(--r-row);

    flex: none;
    width: var(--p-148);
    height: var(--p-83);
    aspect-ratio: auto;
  }

  .pic:global(.has-art) {
    background-position: center;
    background-size: cover;
  }

  .pic:global(.has-art) > :global(*) {
    display: none;
  }

  .ept {
    min-width: 0;
  }

  .ept b,
  .ept > span {
    display: block;
    overflow-wrap: anywhere;
  }

  .ept b {
    font-weight: 600;
    line-height: var(--p-18);
    letter-spacing: 0.14px;
  }

  .ept > span {
    margin-top: var(--p-4);
    font-size: var(--p-13);
    line-height: var(--p-16);
    color: var(--color-text-tertiary);
  }

  .ept > .o {
    display: -webkit-box;
    overflow: hidden;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
  }

  .pickb {
    --s: var(--p-18);

    padding: 0 var(--p-4);
  }

  .pickb.on {
    color: var(--color-accent-base);
  }

  @media (max-width: 759px) {
    .epg {
      grid-template-columns: 1fr;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    :is(a, button).ep:active {
      transform: none;
    }
  }
</style>
