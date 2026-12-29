<script lang="ts">
  import { resolve } from '$app/paths';
  import type { Item } from '../api/types';
  import { uniqueById } from '../detail-rules';
  import { duration, progress } from '../format';
  import { hasPicture } from '../home-rules';
  import { t } from '../i18n';
  import { hold } from '../parts/hold';
  import Sign from '../parts/Sign.svelte';
  import { placeMs, placeRunMs } from '../player/logic';
  import { marks } from '../state/marks.svelte';
  import Art from '../ui/Art.svelte';

  // The episodes of a season in two columns (EpisodesRowsLayout.swift). While `chosen` is a list a press picks instead of playing.
  let { items, chosen, pick, menu }: { items: Item[]; chosen: string[] | null; pick: (id: string) => void; menu: (el: HTMLElement, e: Item) => void } = $props();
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
    <Art has={hasPicture(e.images, 'primary')} symbol="tv" id={e.id} kind="primary" width={320} rev={e.rev} color={e.image?.color} />
    {#if r.part !== null}<span class="bar"><i style="transform: scaleX({r.part / 100})"></i></span>{/if}
    {#if chosen}<span class="s-badge s-c pickb" class:on><Sign n={on ? 'checkC' : 'circle'} /></span>{:else if r.done}<span class="s-badge s-c"><Sign n="tick" /></span>{/if}
  </span>
  <span class="ept">
    <b>{e.episodeNumber ? `${e.episodeNumber}. ` : ''}{e.title}</b>
    {#if r.time}<span>{r.time}</span>{/if}
    {#if e.overview}<span class="o">{e.overview}</span>{/if}
  </span>
{/snippet}

<div class="epg">
  {#each uniqueById(items) as e (e.id)}
    {#if chosen}
      <button class="ep" id="ep-{e.id}" type="button" aria-pressed={chosen.includes(e.id)} aria-label={t('Folge wählen: {name}', { name: e.title })} onclick={() => pick(e.id)}>{@render inner(e)}</button>
    {:else}
      <a class="ep" id="ep-{e.id}" href={resolve('/play/[id]', { id: e.id })} aria-label="{t('Abspielen')}: {e.title}" use:hold={(el) => menu(el, e)}>{@render inner(e)}</a>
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

  .ep:active {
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
    .ep:active {
      transform: none;
    }
  }
</style>
