<script lang="ts">
  import Icon from '#lib/ui/Icon.svelte';
  import { onMount } from 'svelte';
  import { v1 } from '#lib/api/client';
  import { errorText } from '#lib/api/error-text';
  import type { DropResult } from '#lib/api/music';
  import type { Library } from '#lib/api/types';
  import StateView from '#lib/ui/StateView.svelte';
  import PageHead from '#lib/settings/PageHead.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import { size } from '#lib/format';
  import { t } from '#lib/i18n';
  import MusicSlskd from './MusicSlskd.svelte';
  import MusicWanted from './MusicWanted.svelte';
  import MusicQuarantine from './MusicQuarantine.svelte';
  import MusicLidarr from './MusicLidarr.svelte';
  import MusicUsenet from './MusicUsenet.svelte';
  import MusicRights from './MusicRights.svelte';
  import MusicAcoustid from './MusicAcoustid.svelte';

  // Drop import: drag a zip or loose audio files (or a folder) onto the zone. The server puts them into "Swiftly Import" of the chosen music library and scans.
  let libs = $state<Load<Library[]>>(loading);
  let library = $state('');
  let capMb = $state(0);
  let over = $state(false);
  let working = $state(false);
  let error = $state('');
  let result = $state<DropResult | null>(null);
  let picker: HTMLInputElement | undefined = $state();
  let folder: HTMLInputElement | undefined = $state();

  async function load() {
    libs = loading;
    libs = await settle(() => v1.libraries().then((l) => l.filter((x) => x.kind === 'music')), (l) => l.length === 0);
    if (libs.kind === 'ready') library = libs.data[0]?.id ?? '';
    void v1.importCap().then((c) => (capMb = c.maxMb), () => {});
  }
  onMount(() => void load());

  const why = (r: string) =>
    ({
      unsafe_path: t('Der Pfad ist nicht erlaubt.'),
      not_audio: t('Das ist keine Musikdatei.'),
      link: t('Verknüpfungen in der Zip-Datei sind nicht erlaubt.'),
      too_large: t('Zu groß.'),
      duplicate: t('Gibt es schon.'),
      unreadable_zip: t('Die Zip-Datei lässt sich nicht lesen.'),
      too_many_entries: t('Zu viele Dateien in der Zip-Datei.'),
      write_failed: t('Konnte nicht gespeichert werden.')
    })[r] ?? r;

  async function send(files: File[]) {
    if (working || files.length === 0 || !library) return;
    working = true;
    error = '';
    result = null;
    try {
      result = await v1.dropImport(library, files);
    } catch (e) {
      error = (e as { code?: string }).code === 'import_too_large' ? t('Das ist mehr als der Server annimmt ({mb} MB).', { mb: capMb }) : errorText(e);
    }
    working = false;
  }
  function dropped(e: DragEvent) {
    e.preventDefault();
    over = false;
    void send([...(e.dataTransfer?.files ?? [])]);
  }
  const bytes = (r: DropResult) => r.accepted.reduce((n, a) => n + a.bytes, 0);
</script>

<svelte:head><title>{t('Musik holen')} · Swiftly</title></svelte:head>

<PageHead title={t('Musik holen')} />

{#if libs.kind === 'ready'}
  {#if libs.data.length > 1}
    <label class="mf-field lib"><span>{t('Musikbibliothek')}</span>
      <select bind:value={library}>{#each libs.data as l (l.id)}<option value={l.id}>{l.name}</option>{/each}</select>
    </label>
  {/if}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="zone" class:over class:working ondragover={(e) => (e.preventDefault(), (over = true))} ondragleave={() => (over = false)} ondrop={dropped} aria-busy={working}>
    <Icon lucide="upload" role="state" />
    <b>{working ? t('Wird hochgeladen …') : t('Musik hochladen')}</b>
    <span>{t('Dateien, Ordner oder Zip')}{capMb ? ` · ${t('bis {mb} MB auf einmal', { mb: capMb })}` : ''}</span>
    <div class="acts">
      <button class="prim pick" disabled={working} onclick={() => picker?.click()}>{t('Dateien wählen')}</button>
      <button class="gbtn pick" disabled={working} onclick={() => folder?.click()}>{t('Ordner wählen')}</button>
    </div>
    <input bind:this={picker} type="file" multiple accept=".zip,audio/*" hidden onchange={(e) => (void send([...(e.currentTarget.files ?? [])]), (e.currentTarget.value = ''))} />
    <input bind:this={folder} type="file" multiple webkitdirectory hidden onchange={(e) => (void send([...(e.currentTarget.files ?? [])]), (e.currentTarget.value = ''))} />
  </div>

  {#if error}<p class="ad-foot ad-err" role="alert">{error}</p>{/if}
  {#if result}
    <div class="ad-group res ad-in" role="status">
      <div class="ad-row"><b>{t('{n} Dateien angenommen', { n: result.accepted.length })}</b><span class="sz">{size(bytes(result))}</span></div>
      {#if result.scanStarted}<div class="ad-row"><span>{t('Der Server liest sie jetzt ein. Sie tauchen in Kürze unter Musik auf.')}</span></div>{/if}
      {#each result.refused as r (r.name)}
        <div class="ad-row"><span class="nm">{r.name}</span><span class="rs">{why(r.reason)}</span></div>
      {/each}
    </div>
  {/if}
{:else}
  <StateView state={libs as Exclude<typeof libs, { kind: 'ready' }>} retry={load}>
    {#snippet skeleton()}<div class="zone" aria-hidden="true"><div class="msk" style="width: 100%; height: 120px"></div></div>{/snippet}
    {#snippet empty()}
      <div class="ad-pad"><Icon lucide="music" role="state" /><b>{t('Noch keine Musikbibliothek')}</b><span>{t('Lege unter Mediatheken zuerst einen Musikordner an.')}</span></div>
    {/snippet}
  </StateView>
{/if}

<MusicSlskd />
<MusicWanted />
<MusicQuarantine />
<MusicLidarr />
<MusicUsenet />
<MusicRights />
<MusicAcoustid />

<style>
  .lib {
    margin-bottom: var(--space-3);
  }

  .zone {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--space-2);
    padding: var(--space-8) var(--space-4);
    border: 1px dashed var(--color-line-edge);
    border-radius: var(--radius-group);
    background: var(--color-surface-group);
    color: var(--color-text-secondary);
    text-align: center;
    transition: background var(--motion-press), border-color var(--motion-press);
  }

  .zone.over {
    border-color: var(--color-accent-base);
    background: var(--color-accent-quiet);
  }

  .zone.working {
    opacity: 0.7;
  }

  .zone b {
    font-size: var(--type-rail);
    font-weight: 600;
    color: var(--color-text-primary);
  }

  .zone > span {
    font-size: var(--type-label);
    color: var(--color-text-tertiary);
  }

  .acts {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: var(--space-2);
    margin-top: var(--space-3);
  }

  .pick {
    width: auto;
    height: var(--size-tap);
    font-size: var(--type-label);
  }

  .res {
    margin-top: var(--space-5);
  }

  .sz {
    margin-left: auto;
    color: var(--color-text-tertiary);
  }

  .nm {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .rs {
    color: var(--color-status-warning);
    text-align: right;
  }
</style>
