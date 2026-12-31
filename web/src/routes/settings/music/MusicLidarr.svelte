<script lang="ts">
  // Lidarr: where music requests go when it is connected. Profiles and folder come from a test of the connection.
  import { onMount } from 'svelte';
  import { admin, type LidarrProbe, type LidarrView } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { numberOf, type ErrorNumber } from '#lib/api/core';
  import ErrorCode from '#lib/parts/ErrorCode.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import StateView from '#lib/ui/StateView.svelte';
  import Toggle from '#lib/ui/Toggle.svelte';
  import { t } from '#lib/i18n';

  let view = $state<Load<LidarrView | null>>(loading);
  let url = $state('');
  let key = $state('');
  let quality = $state<number | null>(null);
  let meta = $state<number | null>(null);
  let root = $state<string | null>(null);
  let monitor = $state('all');
  let monitorNew = $state('all');
  let enabled = $state(true);
  let saved = $state(false);
  let lists = $state<LidarrProbe | null>(null);
  let busy = $state(false);
  let testing = $state(false);
  let msg = $state<{ bad: boolean; text: string; number?: ErrorNumber } | null>(null);
  let confirmDrop = $state(false);

  const MONITOR = [['all', 'Alle Alben'], ['future', 'Nur neue Alben'], ['missing', 'Nur fehlende Alben'], ['none', 'Nichts']] as const;
  const NEWITEMS = [['all', 'Alle'], ['new', 'Nur neue'], ['none', 'Keine']] as const;

  function fill(v: LidarrView | null) {
    saved = v !== null;
    url = v?.url ?? '';
    key = '';
    quality = v?.qualityProfileId ?? null;
    meta = v?.metadataProfileId ?? null;
    root = v?.rootFolder ?? null;
    monitor = v?.monitor ?? 'all';
    monitorNew = v?.monitorNewItems ?? 'all';
    enabled = v?.enabled ?? true;
    lists = null;
  }
  async function load() {
    view = loading;
    view = await settle(() => admin.lidarr());
    if (view.kind === 'ready') {
      fill(view.data);
      if (view.data) void test();
    }
  }
  onMount(() => void load());

  const canTest = $derived(url.trim().length > 0 && (key.trim().length > 0 || saved));
  async function test() {
    if (testing || !canTest) return;
    testing = true;
    msg = { bad: false, text: t('Wir testen …') };
    try {
      const p = await admin.lidarrTest({ url: url.trim(), ...(key.trim() ? { apiKey: key.trim() } : {}) });
      lists = p;
      quality ??= p.qualityProfiles[0]?.id ?? null;
      meta ??= p.metadataProfiles[0]?.id ?? null;
      root ??= p.rootFolders[0]?.path ?? null;
      msg = { bad: false, text: t('Verbunden · {app} {version}', { app: p.status.app, version: p.status.version }) };
    } catch (e) {
      lists = null;
      msg = { bad: true, text: errorText(e), number: numberOf(e) };
    }
    testing = false;
  }

  async function save(ev: SubmitEvent) {
    ev.preventDefault();
    if (busy) return;
    if (!url.trim()) return void (msg = { bad: true, text: t('Trag die Adresse ein.') });
    if (!saved && !key.trim()) return void (msg = { bad: true, text: t('Trag den API-Schlüssel ein.') });
    if (quality === null || meta === null || !root) return void (msg = { bad: true, text: t('Teste erst die Verbindung und wähl Profile und Ordner.') });
    busy = true;
    try {
      const v = await admin.lidarrSave({ url: url.trim(), ...(key.trim() ? { apiKey: key.trim() } : {}), qualityProfileId: quality, metadataProfileId: meta, rootFolder: root, monitor, monitorNewItems: monitorNew, enabled });
      view = { kind: 'ready', data: v };
      const keep = lists;
      fill(v);
      lists = keep;
      msg = { bad: false, text: t('Gespeichert') };
    } catch (e) {
      msg = { bad: true, text: errorText(e), number: numberOf(e) };
    }
    busy = false;
  }

  async function drop() {
    if (busy) return;
    busy = true;
    try {
      await admin.lidarrDelete();
      view = { kind: 'ready', data: null };
      fill(null);
      msg = { bad: false, text: t('Getrennt') };
    } catch (e) {
      msg = { bad: true, text: errorText(e), number: numberOf(e) };
    }
    confirmDrop = false;
    busy = false;
  }
</script>

<h2 class="ad-sec">{t('Lidarr')}</h2>
{#if view.kind !== 'ready'}
  <StateView state={view} retry={load}>
    {#snippet skeleton()}<div class="ad-group"><div class="ad-skel"></div><div class="ad-skel"></div></div>{/snippet}
  </StateView>
{:else}
  <div class="ad-in">
    <form class="ad-group mf" onsubmit={save}>
      <div class="mf-ev">
        <span><b>{saved ? (enabled ? t('Verbunden') : t('Aus')) : t('Noch nicht eingerichtet')}</b></span>
        {#if saved}<Toggle on={enabled} label={t('Lidarr an')} change={(on) => (enabled = on)} />{/if}
      </div>
      <label class="mf-field"><span>{t('Adresse')}</span>
        <input type="url" inputmode="url" autocapitalize="none" autocomplete="off" spellcheck="false" placeholder="http://lidarr:8686" bind:value={url} oninput={() => ((msg = null), (lists = null))} />
      </label>
      <label class="mf-field"><span>{t('API-Schlüssel')}</span>
        <input type="password" autocomplete="off" spellcheck="false" placeholder={saved ? t('Leer lassen, um den alten zu behalten') : t('API-Schlüssel')} bind:value={key} oninput={() => ((msg = null), (lists = null))} />
      </label>
      <button class="ad-btn" type="button" disabled={!canTest || testing} onclick={test}>{testing ? t('Wir testen …') : t('Verbindung testen')}</button>
      <p class="mf-msg" class:ad-err={msg?.bad} role="status">{msg?.text ?? ''}</p>
      <ErrorCode number={msg?.number} />
      {#if lists}
        <label class="mf-field"><span>{t('Qualitätsprofil')}</span>
          <select bind:value={quality}>{#each lists.qualityProfiles as p (p.id)}<option value={p.id}>{p.name}</option>{/each}</select>
        </label>
        <label class="mf-field"><span>{t('Metadatenprofil')}</span>
          <select bind:value={meta}>{#each lists.metadataProfiles as p (p.id)}<option value={p.id}>{p.name}</option>{/each}</select>
        </label>
        <label class="mf-field"><span>{t('Zielordner')}</span>
          <select bind:value={root}>{#each lists.rootFolders as r (r.id)}<option value={r.path}>{r.path}</option>{/each}</select>
        </label>
        <label class="mf-field"><span>{t('Was bei einem Künstler überwacht wird')}</span>
          <select bind:value={monitor}>{#each MONITOR as [id, name] (id)}<option value={id}>{t(name)}</option>{/each}</select>
        </label>
        <label class="mf-field"><span>{t('Spätere Alben des Künstlers')}</span>
          <select bind:value={monitorNew}>{#each NEWITEMS as [id, name] (id)}<option value={id}>{t(name)}</option>{/each}</select>
        </label>
      {/if}
      <div class="mf-acts">
        <button class="ad-btn primary" type="submit" disabled={busy}>{t('Speichern')}</button>
        {#if saved}
          {#if confirmDrop}
            <button class="ad-btn danger" type="button" disabled={busy} onclick={drop}>{t('Wirklich trennen')}</button>
          {:else}
            <button class="ad-btn danger" type="button" onclick={() => (confirmDrop = true)}>{t('Trennen')}</button>
          {/if}
        {/if}
      </div>
    </form>
    <p class="ad-foot">{t('Mit Lidarr holt der Server Alben über Usenet oder Torrent. Ohne Lidarr holt Soulseek sie, wenn es eingerichtet ist.')}</p>
  </div>
{/if}
