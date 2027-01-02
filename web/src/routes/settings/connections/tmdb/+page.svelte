<script lang="ts">
  // The key for TMDB: the one that came with the server or an own one, which goes in once and never comes back.
  import { onMount } from 'svelte';
  import { admin, type TmdbState } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { failText } from '#lib/settings/wish';
  import { loading, settle, type Load } from '#lib/state/load';

  let view = $state<Load<TmdbState>>(loading);
  let form = $state(false);
  async function load() {
    view = loading;
    view = await settle(() => admin.tmdbKey());
  }
  onMount(() => void load());
  const later = t('Gilt ab dem nächsten Start des Servers.');
  async function save(v: Record<string, string>) {
    try {
      view = { kind: 'ready', data: await admin.setTmdbKey(v.key.trim()) };
    } catch (e) {
      return failText(e);
    }
  }
  async function drop() {
    try {
      view = { kind: 'ready', data: await admin.dropTmdbKey() };
      toast(later);
    } catch (e) {
      toast(failText(e), 'warn');
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(s)}
    <!-- The sentence is TMDB's own and stays in English. -->
    <Cells foot="This product uses TMDB and the TMDB APIs but is not endorsed, certified, or otherwise approved by TMDB."> <!-- design: allow TMDB requires this notice -->
      <Cell n="key" title={t('Eigener Schlüssel')} value={s.set ? '••••••••••••' : s.builtIn ? t('Eingebaut') : t('Keiner')} end="go" onclick={() => (form = true)} />
      {#if s.set}<Cell n="trash" tone="kill" title={t('Eigenen Schlüssel entfernen')} onclick={() => void drop()} />{/if}
    </Cells>
  {/snippet}
</Wait>
{#if form}<Form title={t('Eigener Schlüssel')} ok={t('Speichern')} said={later} fields={[{ key: 'key', label: t('TMDB-Schlüssel'), type: 'password', max: 512 }]} {save} close={() => (form = false)} />{/if}
