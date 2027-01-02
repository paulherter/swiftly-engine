<script lang="ts">
  // What is new in a version of the server, and who is playing: then it is installed afterwards, by itself.
  import type { UpdateInfo } from '../api/admin';
  import { t } from '../i18n';
  import Sheet from '../parts/Sheet.svelte';
  import { watchers } from './update-rules';
  let { info, go, close }: { info: UpdateInfo; go: () => void; close: () => void } = $props();
  const who = $derived(watchers(info, t));
</script>

<Sheet title={t('Version {version}', { version: info.latest ?? '' })} {close}>
  {#if info.notes?.length}<ul>{#each info.notes as note, i (i)}<li class="s-say">{note}</li>{/each}</ul>{/if}
  {#each who as line (line)}<p class="s-say who">{line}</p>{/each}
  {#snippet end()}
    <button type="button" onclick={close}>{t('Später|Update')}</button>
    <button type="button" onclick={go}>{who.length ? t('Danach aktualisieren') : t('Aktualisieren|Verb')}</button>
  {/snippet}
</Sheet>

<style>
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .who {
    font-weight: 600;
    color: var(--color-text-primary);
  }
</style>
