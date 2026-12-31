<script lang="ts">
  import { page } from '$app/state';
  import { v1 } from '#lib/api/client';
  import type { TrackRow } from '#lib/api/music';
  import { queryParam } from '#lib/format';
  import { t } from '#lib/i18n';
  import { frame } from '#lib/state/frame.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { Pager } from '#lib/state/pager.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import PagedSongs from '#lib/ui/music/PagedSongs.svelte';

  // Every song of an artist, the most heard first ("Top-Songs", Alle).
  const artist = $derived(queryParam(page.url, 'artist'));
  let list = $state(new Pager<TrackRow>(async () => ({ items: [], total: 0, sort: '', sorts: [] })));
  let name = $state('');
  $effect(() => {
    const id = artist;
    const next = new Pager<TrackRow>((cursor) => v1.musicTracks({ artistId: id || undefined, sort: 'played', cursor, limit: 100 }), `songs-of:${id}`);
    list = next;
    void next.load();
    name = '';
    if (id) v1.musicArtist(id).then((a) => id === artist && (name = a.artist.name), () => {});
  });
  $effect(() => void (frame.title = name || t('Songs')));
  stands(() => ({ kind: 'plain' }));
</script>

<svelte:head><title>{name || t('Songs')} · Swiftly</title></svelte:head>

<div class="content s-page s-listpage">
  <h1 data-name>{name || t('Songs')}</h1>
  {#if list.view.kind === 'ready'}<PagedSongs {list} here={artist} source={artist ? `artist:${artist}` : ''} />
  {:else}
    <StateView state={list.view} retry={() => void list.load()}>
      {#snippet skeleton()}<div class="s-songs" aria-hidden="true">{#each Array(10) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}</div>{/snippet}
    </StateView>
  {/if}
</div>
