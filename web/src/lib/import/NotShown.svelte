<script lang="ts">
  // Collections that came over with seasons or episodes in them: a collection here does not show those yet.
  import { t } from '../i18n';
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import { num } from './words';
  let { list = [], title }: { list?: { name: string; count: number }[]; title?: string } = $props();
  const FEW = 8;
  let all = $state(false);
</script>

{#if list.length}
  <Cells {title} foot={t('Alles ist übernommen. In der Sammlung siehst du sie hier aber noch nicht.')}>
    {#each all ? list : list.slice(0, FEW) as c, i (i)}<Cell n="stack" title={c.name} value={num(c.count)} />{/each}
    {#if list.length > FEW && !all}<Cell n="hist" title={t('Alle {n} zeigen', { n: list.length })} onclick={() => (all = true)} />{/if}
  </Cells>
{/if}
