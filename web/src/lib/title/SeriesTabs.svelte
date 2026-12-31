<script lang="ts" module>
  export type SeriesTab = 'eps' | 'cast' | 'similar' | 'extras';
</script>

<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { CastEntry } from '../detail-rules';
  import { t } from '../i18n';
  import Tabs from '../parts/Tabs.svelte';
  import People from './People.svelte';

  // Below the head of every series, on the server or not: the open season with its episodes first, the people and similar titles
  // beside it. `season` names the first tab ('' leaves it out), `seasons` opens the list to choose from. A tab without a snippet is left out.
  type Props = { label: string; season: string; seasons?: (b: HTMLElement) => void; cast: CastEntry[]; castLoading?: boolean; tab: SeriesTab; change: (v: SeriesTab) => void; eps: Snippet; similar?: Snippet; extras?: Snippet };
  let { label, season, seasons, cast, castLoading = false, tab, change, eps, similar, extras }: Props = $props();
  const list = $derived(
    ([season && ['eps', season], (castLoading || cast.length > 0) && ['cast', t('Besetzung')], similar && ['similar', t('Ähnliches')], extras && ['extras', t('Extras')]] as ('' | false | undefined | [SeriesTab, string])[]).filter((x) => !!x)
  );
  const shown = $derived(list.some(([v]) => v === tab) ? tab : list[0]?.[0]);
</script>

{#if list.length}<Tabs {list} value={shown ?? 'eps'} {change} arrow={list[0][0] === 'eps' ? seasons : undefined} {label} />{/if}
{#key shown}
  <div class="pane" role="tabpanel">
    {#if shown === 'eps'}{@render eps()}
    {:else if shown === 'cast'}<div class="folks"><People people={cast} /></div>
    {:else if shown === 'extras'}<div class="exs">{@render extras?.()}</div>
    {:else if shown === 'similar'}{@render similar?.()}{/if}
  </div>
{/key}

<style>
  .pane :global(.rail) {
    margin-top: var(--p-28);
  }

  .pane > :global(.pgrid),
  .folks,
  .exs {
    margin-top: var(--p-28);
  }

  .folks {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(var(--p-88), 1fr));
    gap: var(--p-28) var(--p-12);
  }

  .exs {
    display: flex;
    flex-wrap: wrap;
    gap: var(--p-24) var(--p-12);
  }

  .exs > :global(.tile) {
    width: var(--p-210);
  }

  @media (max-width: 759px) {
    .folks {
      grid-template-columns: repeat(3, 1fr);
      justify-items: center;
    }
  }
</style>
