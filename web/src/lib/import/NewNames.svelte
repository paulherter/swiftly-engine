<script lang="ts">
  // Who gets another name here, because an account of somebody else has theirs.
  import type { Renamed } from '../api/import';
  import { t } from '../i18n';
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  let { list = [] }: { list?: Renamed[] } = $props();
</script>

{#if list.length}
  <Cells title={t('Neuer Name')}>{#each list as r (r.to)}<Cell n="person" title={r.to} sub={t('Den Namen „{name}“ hat hier schon ein anderes Konto.', { name: r.from })} />{/each}</Cells>
{/if}
