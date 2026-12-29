<script lang="ts">
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { one } from '#lib/settings/person.svelte';
  import { place } from '#lib/settings/place.svelte';
  import { unratedGroups } from '#lib/settings/unrated';
  $effect(() => void (place.title = t('Ohne Altersangabe')));
</script>

{#if one.view.kind === 'ready'}
  {@const set = one.view.data.p.blockUnratedItems ?? []}
  <Cells>
    {#each unratedGroups() as [id, n, title] (id)}
      {@const on = set.includes(id)}
      <Cell {n} {title} {on} onclick={() => void one.set({ blockUnratedItems: on ? set.filter((x) => x !== id) : [...set, id] })} />
    {/each}
  </Cells>
{/if}
