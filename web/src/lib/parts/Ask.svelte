<script lang="ts">
  import Sheet from './Sheet.svelte';
  import { t } from '../i18n';

  // The question before something goes away. Opened with ask() (ask.ts).
  let { title, text, ok, warn, done }: { title: string; text?: string; ok: string; warn: boolean; done: (yes: boolean) => void } = $props();
</script>

<Sheet {title} close={() => done(false)}>
  {#if text}<p class="s-say">{text}</p>{/if}
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={() => done(false)}>{t('Abbrechen')}</button>
    <button type="button" class:s-warn={warn} onclick={() => done(true)}>{ok}</button>
  {/snippet}
</Sheet>
