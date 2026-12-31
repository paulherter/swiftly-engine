<script lang="ts">
  import { v1 } from '#lib/api/client';
  import type { ChartRange, OutRow, OutSong } from '#lib/api/music';
  import { t } from '#lib/i18n';
  import Btn from '#lib/parts/Btn.svelte';
  import Chip from '#lib/parts/Chip.svelte';
  import State from '#lib/parts/State.svelte';
  import { frame } from '#lib/state/frame.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { askRow, keptRow } from '#lib/state/out-row';
  import { hearing } from '#lib/state/song-asks.svelte';
  import Songs from '#lib/ui/music/Songs.svelte';
  import StateView from '#lib/ui/StateView.svelte';

  // The charts: the fifty songs heard most in the world, by week, month, year or all the time. What is here plays from there on.
  let range = $state<ChartRange>('week');
  let row = $state.raw<OutRow<OutSong>>();
  let done = $state(false);
  let again = $state(0);
  $effect(() => {
    void again;
    const r = range;
    row = keptRow(`charts:${r}`);
    done = false;
    return askRow<OutSong>(`charts:${r}`, () => hearing(() => v1.outCharts(r)), (got, over) => ((row = got), (done = over)));
  });
  $effect(() => void (frame.title = t('Charts')));
  stands(() => ({ kind: 'plain' }));
  const list = $derived<[ChartRange, string][]>([['week', t('Woche')], ['month', t('Monat')], ['year', t('Jahr')], ['all_time', t('Aller Zeiten')]]);
  const sources = [['ListenBrainz', 'https://listenbrainz.org'], ['MusicBrainz', 'https://musicbrainz.org']] as const;
</script>

<svelte:head><title>{t('Charts')} · Swiftly</title></svelte:head>

<div class="content s-page s-listpage">
  <h1 data-name>{t('Charts')}</h1>
  <div class="s-tools" role="group" aria-label={t('Zeitraum')}>{#each list as [v, word] (v)}<Chip on={range === v} onclick={() => (range = v)}>{word}</Chip>{/each}</div>
  {#if row?.items.length}
    <Songs mixed={row.items} source="charts" />
    <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
    <small>{t('Quelle')}: {#each sources as [name, href], i (href)}{i ? ', ' : ''}<a {href} target="_blank" rel="noreferrer">{name}</a>{/each}</small>
  {:else}
    <StateView state={{ kind: done ? 'empty' : 'loading' }} retry={() => again++}>
      {#snippet skeleton()}<div class="s-songs">{#each Array(12) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}</div>{/snippet}
      {#snippet empty()}
        <State n="music" title={t('Die Charts sind gerade nicht zu erreichen')}>
          {#snippet ways()}<Btn kind="side" compact onclick={() => again++}>{t('Nochmal versuchen')}</Btn>{/snippet}
        </State>
      {/snippet}
    </StateView>
  {/if}
</div>

<style>
  small {
    font-size: var(--p-13);
    color: var(--color-text-tertiary);
  }

  small a {
    text-decoration: underline;
    text-underline-offset: 3px;
  }
</style>
