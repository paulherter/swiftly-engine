<script lang="ts">
  import { here } from '#lib/settings/here.svelte';
  import { onMount } from 'svelte';
  import { admin, type AdminLibrary } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import { errorText } from '#lib/api/error-text';
  import type { LibraryOptions, LibraryOptionsPatch } from '#lib/api/identify';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import Choice from '#lib/settings/Choice.svelte';
  import DetailRow from '#lib/settings/DetailRow.svelte';
  import Form from '#lib/settings/Form.svelte';
  import { goto } from '#lib/settings/go';
  import { infoChoices, libraryDetails, libraryTrouble, nfoChoices, nfoOf, nfoPatch, PREPARED, preparedList, preparedPatch, preparedWord, type Prepared } from '#lib/settings/library-rules';
  import MusicUpload from '#lib/settings/MusicUpload.svelte';
  import { missingCount } from '#lib/settings/missing-rules';
  import { href } from '#lib/settings/pages';
  import { place } from '#lib/settings/place.svelte';
  import PickSheet from '#lib/settings/PickSheet.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { features } from '#lib/state/features.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  const id = here.at?.params.id ?? '';
  type Data = { library: AdminLibrary; options: LibraryOptions; missing: number };
  let view = $state<Load<Data>>(loading);
  let naming = $state(false);
  let preparing = $state(false);
  let removing = $state(false);
  const find = async () => {
    const l = (await admin.libraries()).find((x) => x.id === id);
    if (!l) throw new Error('no such library');
    return l;
  };
  const gone = async () => (await admin.missing(id, 0, 1)).total;
  async function load() {
    view = loading;
    view = await settle(async () => {
      const [library, options, missing] = await Promise.all([find(), v1.libraryOptions(id), gone()]);
      return { library, options, missing };
    });
  }
  $effect(() => {
    if (view.kind === 'ready') place.title = view.data.library.name;
  });
  onMount(() => {
    void load();
    const timer = setInterval(async () => {
      if (document.hidden || view.kind !== 'ready' || view.data.library.scanState !== 'scanning') return;
      const now = await Promise.all([find(), gone()]).catch(() => null);
      if (now && view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, library: now[0], missing: now[1] } };
    }, 3000);
    return () => clearInterval(timer);
  });

  const put = (part: Partial<LibraryOptions>) => {
    if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, options: { ...view.data.options, ...part } } };
  };
  async function save(patch: LibraryOptionsPatch) {
    if (view.kind !== 'ready') return;
    const keys = Object.keys(patch) as (keyof LibraryOptions)[];
    const was = Object.fromEntries(keys.map((k) => [k, view.kind === 'ready' ? view.data.options[k] : undefined]));
    put(patch);
    try {
      await v1.setLibraryOptions(id, patch);
    } catch {
      put(was);
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  function prepare(now: Prepared[]) {
    const patch = view.kind === 'ready' ? preparedPatch(view.data.options, now) : {};
    if (Object.keys(patch).length) void save(patch);
  }
  async function rename(v: Record<string, string>) {
    try {
      const { name } = await v1.renameLibrary(id, v.name.trim());
      if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, library: { ...view.data.library, name } } };
    } catch (e) {
      return errorText(e);
    }
  }
  async function remove(name: string) {
    const text = t('Deine Dateien bleiben, wie sie sind. Plätze in Sammlungen und eigene Änderungen gehen verloren. Du kannst den Ordner später wieder hinzufügen.');
    if (removing || !(await ask(t('„{name}“ entfernen?', { name }), t('Entfernen'), { text }))) return;
    removing = true;
    try {
      await admin.removeLibrary(id);
      toast(t('Mediathek entfernt'));
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      void goto(href('libraries'), { replace: true });
    } catch (e) {
      toast(errorText(e), 'warn');
      removing = false;
    }
  }
  async function scan() {
    if (view.kind !== 'ready') return;
    const library = view.data.library;
    view.data.library = { ...library, scanState: 'scanning' };
    try {
      await admin.scan(id);
    } catch {
      view.data.library = library;
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>


<Wait {view} again={() => void load()}>
  {#snippet children({ library, options, missing })}
    {@const reading = library.scanState === 'scanning'}
    <Cells foot={library.scanState === 'offline' ? t('Ist die Platte da, und darf der Benutzer aus PUID den Ordner lesen? Danach neu einlesen.') : undefined}>
      <Cell n="pencil" title={t('Name')} value={library.name} end="go" onclick={() => (naming = true)} />
      {#each library.folders ?? [] as path (path)}<Cell n="folder" title={t('Ordner')} sub={path} />{/each}
    </Cells>
    <Cells title={t('Einlesen')}>
      <Cell n="reload" title={reading ? t('Wird gelesen …') : t('Neu einlesen')} verb={t('Einlesen|Verb')} sub={libraryTrouble(library) || undefined} badSub disabled={reading} onclick={() => void scan()} />
      {#if missing}<Cell n="eyeOff" title={missingCount(missing)} end="go" href={href(`libraries/${id}/missing`)} />{/if}
      <Choice n="doc" title={t('NFO-Dateien')} list={nfoChoices(options)} value={nfoOf(options)} change={(v) => void save(nfoPatch(v))} />
      {#if library.kind !== 'music'}<Cell n="film2" title={t('Vorbereiten')} value={preparedWord(options)} end="menu" onclick={() => (preparing = true)} />{/if}
    </Cells>
    <Cells title={t('Infos')} foot={t('Gilt für alles, was ab jetzt gelesen wird.')}>
      <Choice n="globe" title={t('Sprache')} list={infoChoices('language', options.language)} value={options.language ?? ''} change={(language) => void save({ language })} />
    </Cells>
    {#if library.kind === 'music' && features.musicFetch}<MusicUpload library={id} />{/if}
    <DetailRow to={`libraries/${id}`} own={libraryDetails(options)} />
    <Cells><Cell n="trash" tone="kill" title={removing ? t('Wird entfernt …') : t('Mediathek entfernen')} disabled={removing} onclick={() => void remove(library.name)} /></Cells>
  {/snippet}
</Wait>

{#if preparing && view.kind === 'ready'}
  {@const o = view.data.options}
  <PickSheet title={t('Vorbereiten')} list={preparedList()} chosen={PREPARED.filter((k) => o[k])} done={(now) => ((preparing = false), prepare(now))} />
{/if}
{#if naming && view.kind === 'ready'}
  <Form
    title={t('Name der Mediathek')}
    ok={t('Speichern')}
    said={t('Gespeichert')}
    save={rename}
    close={() => (naming = false)}
    fields={[{ key: 'name', label: t('Name'), value: view.data.library.name, max: 128 }]}
  />
{/if}
