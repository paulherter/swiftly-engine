<script lang="ts">
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { librarySign } from '#lib/settings/library-rules';
  import { librariesAfter } from '#lib/settings/person-rules';
  import { one } from '#lib/settings/person.svelte';
  import { place } from '#lib/settings/place.svelte';
  import { withoutShelves } from '#lib/state/shelves';

  $effect(() => void (place.title = t('Mediatheken')));
  function flip(id: string, on: boolean) {
    if (one.view.kind !== 'ready') return;
    const { p, libraries } = one.view.data;
    const next = librariesAfter(p.libraries, libraries.map((l) => l.id), id, on);
    void one.set(next ? { libraries: next } : { allLibraries: true }, { libraries: next });
  }
</script>

{#if one.view.kind === 'ready'}
  {@const { p, libraries } = one.view.data}
  <Cells>
    {#each withoutShelves(libraries) as l (l.id)}
      {@const on = p.libraries === null || p.libraries.includes(l.id)}
      <Cell n={librarySign(l.kind)} title={l.name} {on} onclick={() => flip(l.id, !on)} />
    {:else}<Cell tone="nix" title={t('Noch keine Mediatheken')} />{/each}
  </Cells>
{/if}
