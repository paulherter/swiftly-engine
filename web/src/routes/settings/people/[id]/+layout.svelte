<script lang="ts">
  // The person is loaded once for their page and everything below it.
  import { untrack, type Snippet } from 'svelte';
  import { here } from '#lib/settings/here.svelte';
  import { one } from '#lib/settings/person.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  let { children }: { children: Snippet } = $props();
  const id = $derived(here.at?.params.id ?? '');
  $effect(() => {
    const who = id;
    untrack(() => void one.load(who));
  });
</script>

<Wait view={one.view} again={() => void one.load(id)}>
  {#snippet children()}{@render page_()}{/snippet}
</Wait>
{#snippet page_()}{@render children()}{/snippet}
