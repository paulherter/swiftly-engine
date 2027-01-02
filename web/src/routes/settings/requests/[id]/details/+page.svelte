<script lang="ts">
  // The value of one Sonarr that the server takes by itself.
  import { onMount } from 'svelte';
  import type { ArrInput, ArrService } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cells from '#lib/parts/Cells.svelte';
  import AllAuto from '#lib/settings/AllAuto.svelte';
  import { arr } from '#lib/settings/arr.svelte';
  import { arrDetails } from '#lib/settings/arr-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import { byItself } from '#lib/settings/detail-rules';
  import { here } from '#lib/settings/here.svelte';
  import { place } from '#lib/settings/place.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { type Load } from '#lib/state/load';

  const id = here.at?.params.id ?? '';
  const one = $derived(arr.all.find((x) => x.id === id));
  const view = $derived<Load<ArrService>>(arr.view.kind !== 'ready' ? (arr.view as Load<ArrService>) : one ? { kind: 'ready', data: one } : { kind: 'error', message: '', missing: true });
  $effect(() => void (place.title = t('Genauer einstellen')));
  onMount(() => {
    if (!one) void arr.load();
  });
  const set = (x: ArrService, patch: Partial<ArrInput>) => void arr.set(x, patch);
</script>

<Wait {view} again={() => void arr.load()}>
  {#snippet children(x)}
    <Cells><Choice n="folder" title={t('Ordner pro Staffel')} list={[[true, byItself(t('Ein'))], [false, t('Aus')]]} value={x.seasonFolder ?? true} change={(v) => set(x, { seasonFolder: v })} /></Cells>
    <AllAuto own={arrDetails(x)} back={() => set(x, { seasonFolder: true })} />
  {/snippet}
</Wait>
