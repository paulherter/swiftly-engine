<script lang="ts">
  // A key or an address the server tells only this once. Nothing of it is kept: once the sheet is closed it is gone.
  import { t } from '../i18n';
  import Sheet from '../parts/Sheet.svelte';
  import { toast } from '../parts/toast';
  let { title, say, secret, close }: { title: string; say: string; secret: string; close: () => void } = $props();
  let box: HTMLElement;
  async function copy() {
    try {
      await navigator.clipboard.writeText(secret);
      toast(t('Kopiert'), 'copy');
    } catch {
      // No clipboard on plain http: it is marked, so it can be copied by hand.
      getSelection()?.selectAllChildren(box);
    }
  }
</script>

<Sheet {title} {close}>
  <p class="s-say">{say}</p>
  <div class="secret s-c" bind:this={box}>{secret}</div>
  {#snippet end()}
    <button type="button" onclick={() => void copy()}>{t('Kopieren')}</button>
    <button type="button" onclick={close}>{t('Fertig')}</button>
  {/snippet}
</Sheet>

<style>
  .secret {
    --r: var(--r-row);

    margin: 0 var(--p-20) var(--p-16);
    padding: var(--p-12) var(--p-14);
    background: var(--color-surface-raised);
    font-size: var(--p-13);
    line-height: var(--p-18);
    color: var(--color-text-secondary);
    overflow-wrap: anywhere;
    user-select: all;
  }
</style>
