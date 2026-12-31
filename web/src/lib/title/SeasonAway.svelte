<script lang="ts" module>
  import type { SeasonEpisode } from '../api/types';
  /** Seen before: shown at once when one comes back to the season. */
  const seen = new Map<string, SeasonEpisode[]>();
</script>

<script lang="ts">
  import type { Snippet } from 'svelte';
  import { v1 } from '../api/client';
  import { t } from '../i18n';
  import Btn from '../parts/Btn.svelte';
  import State from '../parts/State.svelte';
  import Episodes from './Episodes.svelte';

  // A season that is not on the server: what can be done about it (`act`), and its episodes out of the catalogue.
  let { tmdbId, season, act }: { tmdbId: number; season: number; act?: Snippet } = $props();
  const key = $derived(`${tmdbId} ${season}`);
  let got = $state.raw<{ key: string; list: SeasonEpisode[] | null } | null>(null);
  const list = $derived(got?.key === key ? got.list : seen.get(key));
  async function load() {
    const of = key;
    got = null;
    const l = await v1.discoverSeason(tmdbId, season).catch(() => null);
    if (l) seen.set(of, l);
    if (of === key) got = { key: of, list: l ?? seen.get(of) ?? null };
  }
  $effect(() => {
    void key;
    void load();
  });
</script>

{#if act}<div class="act">{@render act()}</div>{/if}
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
  .act {
    display: grid;
    gap: var(--p-16);
    width: var(--p-350);
    max-width: 100%;
    padding: var(--p-28) 0 var(--p-14);
  }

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

  @media (max-width: 759px) {
    .act {
      width: 100%;
    }
  }
</style>
