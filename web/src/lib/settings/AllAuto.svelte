<script lang="ts">
  // The one way back on a page of such values. There only while something is set.
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import { t } from '../i18n';
  let { own, back }: { own: readonly unknown[]; back: () => void } = $props();
</script>

{#if own.some((v) => v !== null && v !== undefined)}<Cells><Cell n="reload" title={t('Alles auf Automatisch')} verb={t('Zurücksetzen')} onclick={back} /></Cells>{/if}
