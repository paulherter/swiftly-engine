<script lang="ts">
  import { t } from '#lib/i18n';
  import { FROM } from '#lib/import/move';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { href } from '#lib/settings/pages';
</script>

<Cells title={t('Von')}>
  {#each Object.entries(FROM) as [from, name] (from)}<Cell n="drives" title={name} end="go" href={href(`connections/move/${from}`)} />{/each}
</Cells>
