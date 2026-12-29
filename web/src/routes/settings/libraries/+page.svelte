<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type AdminLibrary } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import { errorText } from '#lib/api/error-text';
  import type { FolderKind, MetadataChoice } from '#lib/api/import';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import Choice from '#lib/settings/Choice.svelte';
  import { infoChoices, librarySign, libraryLine, libraryTrouble } from '#lib/settings/library-rules';
  import { href } from '#lib/settings/pages';
  import { place } from '#lib/settings/place.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import FolderSheet from '#lib/setup/FolderSheet.svelte';
  import { kindName, takeFolder } from '#lib/setup/folder';
  import { chosen, type Folder, type Libraries } from '#lib/setup/wizard';
  import { settle, loading, type Load } from '#lib/state/load';
  import { withoutShelves } from '#lib/state/shelves';

  let view = $state<Load<AdminLibrary[]>>(loading);
  let starting = $state(false);
  let adding = $state(false);
  let collections = $state('');
  let search = $state('');
  /** what the setup asked for; null: not known, or this server has no setup pages */
  let texts = $state<MetadataChoice | null>(null);
  const reading = $derived(starting || (view.kind === 'ready' && view.data.length > 0 && view.data.every((l) => l.scanState === 'scanning')));
  const some = $derived(view.kind === 'ready' && view.data.some((l) => l.scanState === 'scanning'));

  async function load(quiet = false) {
    if (!quiet) view = loading;
    const next = await settle(async () => withoutShelves(await admin.libraries()));
    if (!quiet || next.kind === 'ready') view = next;
    if (next.kind === 'ready') place.values.libraries = String(next.data.length);
  }
  onMount(() => {
    void load();
    v1.items({ kind: 'collection', recursive: true, limit: 1 }).then((p) => (collections = String(p.total)), () => undefined);
    v1.metadata().then(({ language, country }) => (texts = { language, country }), () => undefined);
    admin.subtitles().then((s) => (search = s.configured ? t('Ein') : t('Aus')), () => undefined);
    // While something is being read the counts move: poll gently, only when the tab is visible.
    const timer = setInterval(() => {
      if (!document.hidden && some) void load(true);
    }, 3000);
    return () => clearInterval(timer);
  });

  async function rescan(all: AdminLibrary[]) {
    starting = true;
    try {
      await Promise.all(all.map((l) => admin.scan(l.id)));
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
    await load(true);
    starting = false;
  }

  // Both are sent: the server keeps them together.
  async function choose(part: Partial<MetadataChoice>) {
    if (!texts) return;
    const was = texts;
    const now = { ...was, ...part };
    texts = now;
    try {
      await v1.saveMetadata(now);
    } catch {
      texts = was;
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }

  // The new folder alone is sent; it is read at once.
  async function add(path: string, kind: FolderKind, picked: boolean): Promise<string> {
    const there = view.kind === 'ready' ? view.data.flatMap((l) => l.folders ?? []) : [];
    const taken = there.map((p): Folder => ({ path: p, name: p, kind, videoCount: 0, readable: true, included: false, added: false }));
    const list: Libraries = taken.length ? { kind: 'list', folders: taken } : { kind: 'empty', folders: [] };
    const r = await takeFolder(list, path, kind, picked);
    if (typeof r === 'string') return r;
    try {
      await v1.saveLibraries(chosen(r));
    } catch (e) {
      return errorText(e);
    }
    await load(true);
    return '';
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(libraries)}
    <Cells>
      {#each libraries as l (l.id)}
        <Cell n={librarySign(l.kind)} title={l.name} sub={libraryTrouble(l) || libraryLine(l)} badSub={!!libraryTrouble(l)} value={l.scanState === 'scanning' ? t('Wird gelesen') : undefined} end="go" href={href(`libraries/${l.id}`)} />
      {:else}<Cell tone="nix" title={t('Noch keine Mediatheken')} />{/each}
      <Cell n="plus" tone="add" title={t('Ordner hinzufügen')} onclick={() => (adding = true)} />
    </Cells>
    {#if libraries.length}<Cells><Cell n="reload" title={reading ? t('Wird gelesen …') : t('Alle neu einlesen')} verb={t('Einlesen|Verb')} disabled={reading} onclick={() => void rescan(libraries)} /></Cells>{/if}
    {#if texts}
      <Cells title={t('Titel und Beschreibungen')} foot={t('Eine neue Sprache kommt nach und nach: Swiftly holt die Texte im Hintergrund neu. Ein neues Land gilt nur für neue Titel. Mediatheken mit eigener Sprache bleiben, wie sie sind.')}>
        <Choice n="globe" title={t('Sprache')} list={infoChoices('language', texts.language)} value={texts.language} change={(language) => void choose({ language })} />
        <Choice n="home" title={t('Land')} list={infoChoices('region', texts.country)} value={texts.country} change={(country) => void choose({ country })} />
      </Cells>
    {/if}
    <Cells>
      <Cell n="stack" title={t('Sammlungen')} value={collections} end="go" href={href('libraries/collections')} />
      <Cell n="capO" title={t('Untertitel-Suche')} value={search} end="go" href={href('libraries/subtitles')} />
    </Cells>
  {/snippet}
</Wait>

{#if adding}<FolderSheet kinds={(['movies', 'shows', 'mixed', 'music'] as FolderKind[]).map((k) => [k, kindName(k)])} {add} close={() => (adding = false)} />{/if}
