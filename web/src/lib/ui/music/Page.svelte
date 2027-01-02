<script lang="ts" generics="T">
  import { knowAskDelete } from './ask-delete.svelte';
  import type { Snippet } from 'svelte';
  import type { Load } from '../../state/load';
  import { over } from '../../parts/over';
  import StateView from '../StateView.svelte';
  import ArtistDetail from './ArtistDetail.svelte';
  import Detail from './Detail.svelte';
  // A page with a head in all its states: its quiet shape, the way on when it failed, the page. `of`: whose page it is. From one to the
  // next the old page fades out over the new one, both at their fixed places.
  let { view, of = '', retry, artist = false, ready }: { view: Load<T>; of?: string; retry: () => void; artist?: boolean; ready: Snippet<[T]> } = $props();
  $effect(() => void knowAskDelete());
</script>

{#key of}
  <div class="s-leaf" out:over|global>
    {#if view.kind === 'ready'}{@render ready(view.data)}
    {:else if view.kind === 'loading'}{#if artist}<ArtistDetail wait />{:else}<Detail wait />{/if}
    {:else}<div class="content s-page"><StateView state={view} {retry} /></div>{/if}
  </div>
{/key}
