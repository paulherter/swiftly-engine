<script lang="ts">
  // The one quiet row at the end of a page that leads to the values the server takes by itself.
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import { t } from '../i18n';
  import { detailNote } from './detail-rules';
  import { href } from './pages';
  let { to, own }: { /** the page it is on */ to: string; /** the set values; null = automatic */ own: readonly unknown[] } = $props();
</script>

<!-- the only lead to values most people never need -->
<Cells><Cell n="gauge" title={t('Genauer einstellen')} value={detailNote(own)} end="go" href={href(`${to}/details`)} /></Cells>
