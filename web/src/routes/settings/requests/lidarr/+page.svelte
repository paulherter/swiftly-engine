<script lang="ts">
  // The Lidarr that brings what is asked for in Music: how it is reached and what a new request gets there. Every change is saved at once.
  import { goto } from '#lib/settings/go';
  import { onMount } from 'svelte';
  import type { LidarrView } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import { cleanUrl } from '#lib/import/seerr';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { bare } from '#lib/settings/arr-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import Form from '#lib/settings/Form.svelte';
  import { lidarr } from '#lib/settings/lidarr.svelte';
  import { MONITOR, MONITOR_NEW, oneFolder, oneOf } from '#lib/settings/lidarr-rules';
  import { href } from '#lib/settings/pages';
  import Wait from '#lib/settings/Wait.svelte';
  import type { Load } from '#lib/state/load';

  const view = $derived<Load<LidarrView>>(lidarr.view.kind !== 'ready' ? (lidarr.view as Load<LidarrView>) : lidarr.one ? { kind: 'ready', data: lidarr.one } : { kind: 'error', message: '', missing: true });
  const probe = $derived(lidarr.probe);
  const lists = $derived(probe?.lists ?? null);
  const word = $derived(!probe || probe.state === 'later' ? '' : probe.state === 'wait' ? t('Wird geprüft …') : probe.state === 'ok' ? t('Verbunden') : t('Nicht verbunden'));
  let sheet = $state(false);
  onMount(async () => {
    if (!lidarr.one) await lidarr.load();
    void lidarr.test();
  });
  async function way(v: Record<string, string>) {
    const url = cleanUrl(v.url);
    if (!url) return t('Die Adresse beginnt mit http:// oder https://.');
    return lidarr.way(url, v.key.trim());
  }
  async function drop() {
    if (!(await ask(t('{name} entfernen?', { name: 'Lidarr' }), t('Entfernen'), { text: t('Alben und Dateien dort bleiben. Musik anfragen geht dann nicht mehr.') }))) return;
    // The page asks for the connection that is gone: first back, then away with it.
    // eslint-disable-next-line svelte/no-navigation-without-resolve
    if (await lidarr.drop()) await goto(href('requests'), { replace: true });
  }
</script>

<Wait {view} again={() => void lidarr.load()}>
  {#snippet children(x)}
    <Cells title={t('Verbindung')} number={probe?.state === 'bad' ? probe.number : undefined}>
      <Cell n="link" title={t('Adresse')} value={bare(x.url)} end="go" onclick={() => (sheet = true)} />
      <Cell n="key" title={t('API-Schlüssel')} value="••••••••••••" end="go" onclick={() => (sheet = true)} />
      <Cell n="sync" title={t('Verbindung prüfen')} verb={t('Prüfen')} sub={probe?.why} badSub={probe?.state === 'bad'} value={word} badValue={probe?.state === 'bad'} disabled={probe?.state === 'wait'} onclick={() => void lidarr.test(true)} />
    </Cells>
    <Cells title={t('Vorgaben')}>
      <Choice n="sliders" title={t('Qualitätsprofil')} list={oneOf(lists?.qualityProfiles, x.qualityProfileId)} value={x.qualityProfileId} disabled={!lists} change={(v) => lidarr.set({ qualityProfileId: v })} />
      <Choice n="tag" title={t('Metadatenprofil')} list={oneOf(lists?.metadataProfiles, x.metadataProfileId)} value={x.metadataProfileId} disabled={!lists} change={(v) => lidarr.set({ metadataProfileId: v })} />
      <Choice n="folder" title={t('Zielordner')} list={oneFolder(lists?.rootFolders, x.rootFolder)} value={x.rootFolder} disabled={!lists} change={(v) => lidarr.set({ rootFolder: v })} />
    </Cells>
    <Cells title={t('Wenn jemand einen Künstler anfragt')}>
      <Choice n="stack" title={t('Alben')} list={MONITOR()} value={x.monitor} change={(v) => lidarr.set({ monitor: v })} />
      <Choice n="cal" title={t('Spätere Alben')} list={MONITOR_NEW()} value={x.monitorNewItems} change={(v) => lidarr.set({ monitorNewItems: v })} />
    </Cells>
    <Cells foot={t('Lidarr holt ganze Alben und Künstler, keine einzelnen Lieder.')}>
      <Cell n="requests" title={t('Musik anfragen')} on={x.enabled} onclick={() => lidarr.set({ enabled: !x.enabled })} />
      {#if x.enabled}<Cell n="gauge" title={t('Limits und Rechte')} end="go" href={href('requests/limits')} />{/if}
    </Cells>
    <Cells><Cell n="trash" tone="kill" title={t('{name} entfernen', { name: 'Lidarr' })} onclick={() => void drop()} /></Cells>
    {#if sheet}
      <Form
        title="Lidarr"
        ok={t('Speichern')}
        fields={[
          { key: 'url', label: t('Adresse'), type: 'url', value: x.url },
          { key: 'key', label: t('API-Schlüssel'), type: 'password', placeholder: '••••••••••••', may: true }
        ]}
        save={way}
        close={() => (sheet = false)}
      />
    {/if}
  {/snippet}
</Wait>
