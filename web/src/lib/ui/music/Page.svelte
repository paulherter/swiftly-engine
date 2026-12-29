<script lang="ts" generics="T">
  import type { Snippet } from 'svelte';
  import type { Load } from '../../state/load';
  import StateView from '../StateView.svelte';
  import Detail from './Detail.svelte';
  // A page with a head in all its states: its quiet shape, the way on when it failed, the page.
  let { view, retry, round = false, ready }: { view: Load<T>; retry: () => void; round?: boolean; ready: Snippet<[T]> } = $props();
</script>

{#if view.kind === 'ready'}{@render ready(view.data)}
{:else if view.kind === 'loading'}<Detail wait {round} />
{:else}<div class="content s-page"><StateView state={view} {retry} /></div>{/if}
