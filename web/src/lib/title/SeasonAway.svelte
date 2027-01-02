<script lang="ts">
  import type { SeasonEpisode } from '../api/types';
  import { t } from '../i18n';
  import Btn from '../parts/Btn.svelte';
  import State from '../parts/State.svelte';
  import Episodes from './Episodes.svelte';
  import { knownSeason, readSeason } from './season-list';

  // The episodes of a season that is not on the server, out of the catalogue.
  let { tmdbId, season }: { tmdbId: number; season: number } = $props();
  const key = $derived(`${tmdbId} ${season}`);
  let got = $state.raw<{ key: string; list: SeasonEpisode[] | null } | null>(null);
  const list = $derived(got?.key === key ? got.list : knownSeason(tmdbId, season));
  async function load() {
    const of = key;
    got = null;
    const list = await readSeason(tmdbId, season);
    if (of === key) got = { key: of, list };
  }
  $effect(() => {
    void key;
    void load();
  });
</script>

{#if list === undefined}
  <div class="wait" aria-busy="true">{#each [0, 1, 2, 3] as n (n)}<span class="s-sk s-c epsk"></span>{/each}</div>
{:else if list === null}
  {#snippet again()}<Btn kind="side" compact n="reload" onclick={load}>{t('Nochmal versuchen')}</Btn>{/snippet}
  <State n="warn" title={t('Das hat nicht geklappt')} ways={again} alert />
{:else if !list.length}
  <State n="film" title={t('Noch keine Folgen')} />
{:else}
  <Episodes away={list} />
{/if}

<style>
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
</style>
