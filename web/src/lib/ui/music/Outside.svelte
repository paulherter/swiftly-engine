<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { v1 } from '../../api/client';
  import type { NearArtist, NewReleases, OutRow } from '../../api/music';
  import { t } from '../../i18n';
  import { features } from '../../state/features.svelte';
  import { musicFlag } from '../../state/music.svelte';
  import { cachedReleases, loadReleases } from '../../state/new-releases';
  import { askRow, keptRow } from '../../state/out-row';
  import Rail from '../Rail.svelte';
  import ArtistTile from './ArtistTile.svelte';
  import Charts from './Charts.svelte';
  import ReleaseTile from './ReleaseTile.svelte';

  // The rows of the start page that come from outside, for who may ask for music: the charts, what the artists of the library put out
  // lately, artists close to the ones the person hears. Each has its own state: when one fails, only that one stays away.
  let news = $state<NewReleases | null>(cachedReleases());
  let near = $state.raw<OutRow<NearArtist> | undefined>(keptRow('near:me'));
  let retry: ReturnType<typeof setTimeout> | undefined;
  let tries = 0;
  const askNews = () =>
    void loadReleases().then((r) => {
      if (r.kind !== 'ready') return;
      news = r.data;
      const wait = r.data.retryAfterSecs;
      if (wait !== undefined && tries++ < 3) retry = setTimeout(askNews, Math.min(Math.max(wait, 5), 120) * 1000);
    });
  onDestroy(() => clearTimeout(retry));
  const may = $derived(!!musicFlag.rights?.request);
  $effect(() => {
    if (may && features.music) untrack(askNews);
  });
  $effect(() => (may ? askRow<NearArtist>('near:me', () => v1.outSuggestions(), (r) => (near = r)) : undefined));
</script>

{#if may}<Charts />{/if}
{#if may && news?.available && news.items.length}
  <Rail title={news.title || t('Neu erschienen')} shape="cover">{#each news.items as r (r.mbid)}<ReleaseTile release={r} />{/each}</Rail>
{/if}
{#if may && near?.items.length}
  <Rail title={t('Das könnte dir gefallen')} shape="cover">{#each near.items as a (a.mbid)}<ArtistTile artist={a} />{/each}</Rail>
{/if}
