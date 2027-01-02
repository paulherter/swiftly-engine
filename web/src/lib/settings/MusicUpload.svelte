<script lang="ts">
  // Music into a library from here: files, a folder or a zip, chosen or dropped. The server puts them into "Swiftly Import" and reads them.
  import { onMount } from 'svelte';
  import { v1 } from '../api/client';
  import { errorText } from '../api/error-text';
  import type { DropResult } from '../api/music';
  import { size } from '../format';
  import { t } from '../i18n';
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import { openMenu } from '../parts/menu';
  let { library }: { library: string } = $props();

  let capMb = $state(0);
  let over = $state(false);
  let working = $state(false);
  let error = $state('');
  let result = $state<DropResult | null>(null);
  let files: HTMLInputElement | undefined = $state();
  let folder: HTMLInputElement | undefined = $state();
  onMount(() => void v1.importCap().then((c) => (capMb = c.maxMb), () => undefined));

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

  async function send(list: FileList | null | undefined) {
    const all = [...(list ?? [])];
    if (working || !all.length) return;
    working = true;
    error = '';
    result = null;
    try {
      result = await v1.dropImport(library, all);
    } catch (e) {
      error = (e as { code?: string }).code === 'import_too_large' ? t('Das ist mehr als der Server annimmt ({mb} MB).', { mb: capMb }) : errorText(e);
    }
    working = false;
  }
  const picked = (e: Event & { currentTarget: HTMLInputElement }) => {
    void send(e.currentTarget.files);
    e.currentTarget.value = '';
  };
  const choose = (at: HTMLElement) =>
    openMenu(at, {
      title: t('Musik hochladen'),
      rows: [
        { n: 'doc', label: t('Dateien wählen'), pick: () => files?.click() },
        { n: 'folder', label: t('Ordner wählen'), pick: () => folder?.click() }
      ]
    });
  const bytes = (r: DropResult) => r.accepted.reduce((n, a) => n + a.bytes, 0);
  const line = $derived(error || (result ? [result.accepted.length === 1 ? t('1 Datei angenommen') : t('{n} Dateien angenommen', { n: result.accepted.length }), size(bytes(result))].join(' · ') : capMb ? t('bis {mb} MB auf einmal', { mb: capMb }) : ''));
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class:over ondragover={(e) => (e.preventDefault(), (over = true))} ondragleave={() => (over = false)} ondrop={(e) => (e.preventDefault(), (over = false), void send(e.dataTransfer?.files))}>
  <Cells>
    <Cell n="music" title={working ? t('Wird hochgeladen …') : t('Musik hochladen')} sub={line || undefined} badSub={!!error} disabled={working} verb={t('Auswählen')} onclick={(e) => choose(e.currentTarget)} />
    {#each result?.refused ?? [] as r (r.name)}<Cell n="warnO" title={r.name} sub={why(r.reason)} badSub />{/each}
  </Cells>
</div>
<input bind:this={files} type="file" multiple accept=".zip,audio/*" hidden onchange={picked} />
<input bind:this={folder} type="file" multiple webkitdirectory hidden onchange={picked} />

<style>
  .over {
    border-radius: var(--radius-group);
    outline: 1px dashed var(--color-accent-base);
  }
</style>
