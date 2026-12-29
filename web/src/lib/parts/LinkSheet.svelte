<script lang="ts">
  import Sheet from './Sheet.svelte';
  import Field from './Field.svelte';
  import { t } from '../i18n';
  let { url, close }: { url: string; close: () => void } = $props();
</script>

<Sheet title={t('Link')} {close}>
  <div class="s-lab"><Field label={t('Link')} value={url} readonly onfocus={(e) => e.currentTarget.select()} /></div>
  {#snippet end()}<button type="button" class="s-quiet" onclick={close}>{t('Fertig')}</button>{/snippet}
</Sheet>
