<script lang="ts">
  import { t } from '../i18n';
  import Sheet from '../parts/Sheet.svelte';
  import Sign from '../parts/Sign.svelte';
  import { apps } from './words';
  // Which apps go on working after a move from Jellyfin: a sign for each, its word for who can not see it.
  let { close }: { close: () => void } = $props();
</script>

<Sheet title={t('Welche Apps gehen?')} {close}>
  <div role="list">
    {#each apps() as a (a.name + a.on)}
      <div class="s-srow" role="listitem"><span><b>{a.name}</b><small>{a.on}</small></span><span role="img" aria-label={a.word}><Sign n={a.sign} /></span></div>
    {/each}
  </div>
  {#snippet end()}<button type="button" onclick={close}>{t('Fertig')}</button>{/snippet}
</Sheet>
