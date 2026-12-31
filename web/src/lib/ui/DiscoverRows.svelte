<script lang="ts">
  import type { DiscoverCard, RequestRow } from '#lib/api/types';
  import { standing } from '#lib/discover-rows';
  import { t } from '#lib/i18n';
  import Chip from '#lib/parts/Chip.svelte';
  import type { Found } from '#lib/state/found.svelte';
  import OutTile from '#lib/ui/OutTile.svelte';
  import Rail from '#lib/ui/Rail.svelte';

  // What there is to ask for: the trend, and what is popular, also at one streaming service. `asked`: the requests of the page; `gone` and `news`: what became of requests since.
  let { found, asked, gone, news, menu }: { found: Found; asked: RequestRow[]; gone: string[]; news: Record<string, RequestRow>; menu: (el: HTMLElement, c: DiscoverCard) => void } = $props();
  const rows = [
    ['popular-movie', t('Beliebte Filme')],
    ['popular-tv', t('Beliebte Serien')]
  ] as const;
  /** A chip that is cut off comes in whole, with the edge of the page beside it; one that stands there whole does not move. */
  function pick(e: MouseEvent, service: number) {
    (e.currentTarget as HTMLElement).scrollIntoView({ inline: 'nearest', block: 'nearest', behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
    void found.pick(service);
  }
</script>

{#snippet rail(row: 'trending' | 'popular-movie' | 'popular-tv', title: string)}
  {@const l = found.list(row)}
  {#if l?.items.length}
    <Rail {title} onend={() => void found.more(row)}>
      {#each l.items as x (`${x.kind}${x.tmdbId}`)}
        {@const c = standing(x, asked, gone, news)}
        <OutTile title={c} here={c.inLibrary} request={c.request} menu={(el) => menu(el, c)} />
      {/each}
    </Rail>
  {/if}
{/snippet}

{#if found.ready}
  {@render rail('trending', t('Im Trend'))}
  {#if found.choice}
    {#if found.services?.length}
      <div class="s-chips services" role="group" aria-label={t('Streamingdienste')}>
        <Chip on={found.service === 0} onclick={(e) => pick(e, 0)}>{t('Alle')}</Chip>
        {#each found.services as s (s.id)}<Chip logo={s.logo} on={found.service === s.id} onclick={(e) => pick(e, s.id)}>{s.name}</Chip>{/each}
      </div>
    {:else if !found.services}
      <div class="s-chips services" aria-hidden="true">{#each [0, 1, 2, 3] as n (n)}<span class="s-sk s-c wait"></span>{/each}</div>
    {/if}
  {/if}
  {#key found.shown}{#each rows as [row, title] (row)}{@render rail(row, title)}{/each}{/key}
  {#if found.dry || found.bare}<p class="note" role="status">{found.dry ? t('Vorschläge laden gerade nicht.') : t('Nichts gefunden')}</p>{/if}
  {#if found.choice && found.services?.length}<p class="note source">{t('Daten von TMDB und JustWatch')}</p>{/if}
{:else}
  {#each [0, 1] as i (i)}
    <section class="rail" aria-hidden="true">
      <span class="s-sk s-c hd"></span>
      <div class="track">{#each [0, 1, 2, 3, 4, 5, 6, 7, 8, 9] as n (n)}<span class="tile"><span class="pic s-c s-sk"></span><span class="s-sk s-c l1"></span><span class="s-sk s-c l2"></span></span>{/each}</div>
    </section>
  {/each}
{/if}

<style>
  /* The chips run out at the edges of the page, as over the channels of Live TV. The room above and below is for the ring of the keyboard. */
  .services {
    margin: calc(var(--p-36) - var(--p-6)) calc(-1 * var(--page-x)) calc(-1 * var(--p-6));
    padding: var(--p-6) var(--page-x);
    scroll-padding-inline: var(--page-x);
  }

  .services + :global(.rail) {
    margin-top: var(--p-20);
  }

  .wait {
    flex: none;
    width: var(--p-96);
    height: var(--h-chip);
  }

  .note {
    margin: var(--p-36) 0 0;
    font-size: var(--p-15);
    color: var(--color-text-tertiary);
  }

  .source {
    font-size: var(--p-13);
  }

  .hd {
    width: var(--p-180);
    height: var(--p-20);
  }

  .l1,
  .l2 {
    width: 70%;
    height: var(--p-12);
    margin-top: var(--p-10);
  }

  .l2 {
    width: 40%;
    margin-top: var(--p-6);
  }
</style>
