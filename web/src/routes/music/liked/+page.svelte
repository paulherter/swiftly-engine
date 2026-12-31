<script lang="ts">
  import { v1 } from '#lib/api/client';
  import type { TrackRow } from '#lib/api/music';
  import { t } from '#lib/i18n';
  import { songCount } from '#lib/music-library-rules';
  import State from '#lib/parts/State.svelte';
  import { frame } from '#lib/state/frame.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { Pager } from '#lib/state/pager.svelte';
  import { fetchAndPlay } from '#lib/ui/music/actions';
  import Detail from '#lib/ui/music/Detail.svelte';
  import Page from '#lib/ui/music/Page.svelte';
  import PagedSongs from '#lib/ui/music/PagedSongs.svelte';

  // The liked songs, the last one first.
  const list = new Pager<TrackRow>((cursor) => v1.musicTracks({ favorite: true, cursor, limit: 100 }), 'liked');
  void list.load();
  stands(() => ({ kind: 'heart' }));
  frame.title = t('Lieblingssongs');
  const view = $derived(list.view.kind === 'empty' ? { kind: 'ready' as const, data: null } : list.view);
  const all = () => v1.musicTracks({ favorite: true, limit: 200 }).then((p) => p.items);
</script>

<svelte:head><title>{t('Lieblingssongs')} · Swiftly</title></svelte:head>

<Page {view} retry={() => void list.load()}>
  {#snippet ready()}
    {@const some = list.items.length > 0}
    <Detail title={t('Lieblingssongs')} heart facts={songCount(some ? list.total : 0)} play={some ? () => void fetchAndPlay(all(), 'liked') : undefined} shuffle={() => void fetchAndPlay(all(), 'liked', true)}>
      {#if some}<PagedSongs {list} source="liked" />
      {:else}<State n="heart" title={t('Noch keine Lieblingssongs')} text={t('Das Plus neben einem Song bringt ihn hierher.')} />{/if}
    </Detail>
  {/snippet}
</Page>
