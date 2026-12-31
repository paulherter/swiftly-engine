<script lang="ts">
  // The question before a plugin is installed or updated: what it is and everything it asks for. The yes counts for exactly this file.
  import { pluginsApi, type Plugin, type PluginCheck } from '../api/plugins';
  import { errorText } from '../api/error-text';
  import { t } from '../i18n';
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import Sheet from '../parts/Sheet.svelte';
  import { about, asksFor, hears, may, more, reaches } from './plugin-rules';
  let { check, source, done, close }: { check: PluginCheck; source: string; done: (p: Plugin) => void; close: () => void } = $props();
  let bad = $state('');
  let busy = $state(false);
  async function yes() {
    if (busy) return;
    busy = true;
    bad = '';
    try {
      const p = await pluginsApi.install(check);
      close();
      done(p);
    } catch (e) {
      bad = errorText(e);
    }
    busy = false;
  }
</script>

<Sheet title={check.replaces ? t('„{name}“ aktualisieren?', { name: check.name }) : t('„{name}“ installieren?', { name: check.name })} {close}>
  <div class="asks">
    <Cells>
      <Cell title={t('Was es tut')} sub={about(check)} />
      <Cell title={t('Quelle')} sub={source} />
      <Cell title={t('Version')} value={check.replaces && !check.replaces.same ? `${check.replaces.version} → ${check.version}` : check.version} />
      <Cell title={t('Autor')} value={check.replaces && check.replaces.author !== check.author ? `${check.replaces.author} → ${check.author}` : check.author} />
      <Cell title={t('Erfährt von')} sub={hears(check)} />
      <Cell title={t('Verbindet sich mit')} sub={reaches(check)} />
      <Cell title={t('Darf')} sub={may(check)} />
      <Cell title={t('Fragt nach')} sub={asksFor(check.settings)} />
      {#if more(check)}<Cell title={t('Neu dabei')} sub={more(check)} badSub />{/if}
      <Cell title={t('Prüfsumme (SHA-256)')} sub={check.sha256} />
    </Cells>
    {#if bad}<p class="s-err" role="alert">{bad}</p>{/if}
  </div>
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="button" aria-busy={busy} onclick={() => void yes()}>{check.replaces ? t('Aktualisieren|Plugin') : t('Installieren')}</button>
  {/snippet}
</Sheet>

<style>
  .asks {
    padding: 0 var(--p-20) var(--p-16);
  }

  .asks :global(small) {
    white-space: normal;
    overflow-wrap: anywhere;
  }

  .s-err {
    padding-top: var(--p-14);
  }
</style>
