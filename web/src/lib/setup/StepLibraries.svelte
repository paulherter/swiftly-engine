<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, v1 } from '#lib/api/client';
  import type { FolderKind } from '#lib/api/import';
  import Btn from '#lib/parts/Btn.svelte';
  import Row from '#lib/parts/Row.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';
  import { openMenu } from '#lib/parts/menu';
  import Toggle from '#lib/ui/Toggle.svelte';
  import { t } from '#lib/i18n';
  import { features } from '#lib/state/features.svelte';
  import { shelvesInBrowser, withoutShelves } from '#lib/state/shelves';
  import FolderSheet from './FolderSheet.svelte';
  import { kindName, takeFolder } from './folder';
  import { canSave, chosen, foldersOf, fromDetected, remove, setKind, toggle, unticked, type Folder, type Libraries } from './wizard';

  let { done }: { /** `named`: with folders, or passed over */ done: (named: boolean) => void } = $props();
  let s = $state<Libraries>({ kind: 'detecting' });
  let adding = $state(false);
  // Books: only in a build that shows them (`shelvesInBrowser`), and there only when the server lists them or found this very folder as one.
  const kindsFor = (cur?: FolderKind): FolderKind[] => (shelvesInBrowser && (features.on('books') || cur === 'books') ? ['movies', 'shows', 'mixed', 'music', 'books'] : ['movies', 'shows', 'mixed', 'music']);

  async function detect() {
    s = { kind: 'detecting' };
    try {
      s = fromDetected(withoutShelves(await v1.detect()));
    } catch (e) {
      s = e instanceof ApiError && e.kind === 'offline' ? { kind: 'offline' } : { kind: 'error', message: t('Wir konnten deine Ordner nicht suchen.') };
    }
  }
  onMount(() => {
    void features.refresh();
    void detect();
  });

  async function add(path: string, kind: FolderKind, picked: boolean): Promise<string> {
    const r = await takeFolder(s, path, kind, picked);
    if (typeof r === 'string') return r;
    s = r;
    return '';
  }
  // What the folder holds: a press on its name.
  const kindMenu = (b: HTMLElement, f: Folder) =>
    openMenu(b, {
      title: f.name,
      rows: [
        ...kindsFor(f.kind).map((k) => ({ label: kindName(k), on: k === f.kind, pick: () => void (s = setKind(s, f.path, k)) })),
        ...(f.added ? ['line' as const, { n: 'trash' as const, label: t('Entfernen'), warn: true, pick: () => void (s = remove(s, f.path)) }] : [])
      ]
    });

  async function save() {
    if (!canSave(s)) return;
    const folders = foldersOf(s);
    const specs = chosen(s);
    const leave = unticked(s);
    s = { kind: 'saving', folders };
    try {
      await v1.saveLibraries(specs, leave);
      done(specs.length > 0);
    } catch (e) {
      s = { kind: 'saveFailed', folders, message: e instanceof ApiError && e.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : t('Das Speichern hat nicht geklappt. Versuch es gleich noch mal.') };
    }
  }
  const busy = $derived(s.kind === 'saving');
</script>

{#if s.kind === 'detecting'}
  <div class="gate-wait" role="status"><i class="s-spin"></i><p class="gate-say">{t('Wir suchen deine Ordner')}</p></div>
{:else if s.kind === 'offline' || s.kind === 'error'}
  <State n={s.kind === 'offline' ? 'nowifi' : 'warn'} title={s.kind === 'offline' ? t('Server antwortet nicht') : t('Das hat nicht geklappt')} text={s.kind === 'offline' ? t('Läuft er noch, oder hängt das WLAN?') : s.message} alert>
    {#snippet ways()}<Btn compact n="reload" onclick={detect}>{t('Nochmal versuchen')}</Btn>{/snippet}
  </State>
{:else}
  <div class="gate-form">
    <div class="s-group s-c">
      {#each s.folders as f (f.path)}
        <div class="s-srow folder" class:off={!f.readable}>
          <button type="button" class="what" disabled={!f.readable || busy} aria-haspopup="menu" aria-expanded="false" aria-label={t('Art von {name}', { name: f.name })} onclick={(e) => kindMenu(e.currentTarget, f)}>
            <b>{kindName(f.kind)}{#if f.readable}<Sign n="updown" />{/if}</b><small>{f.path}</small>
            {#if !f.readable}<small class="no">{t('Swiftly darf diesen Ordner nicht lesen.')}</small>{/if}
          </button>
          {#if f.readable}<Toggle on={f.included} label={t('{name} aufnehmen', { name: f.name })} disabled={busy} change={() => (s = toggle(s, f.path))} />{/if}
        </div>
      {/each}
      <Row n="plus" title={t('Ordner hinzufügen')} disabled={busy} onclick={() => (adding = true)} />
    </div>
    {#if s.kind === 'empty'}<p class="gate-say">{t('Unter /media liegt noch nichts. Hast du den Ordner in deine Docker-Datei eingebunden?')}</p>{/if}
    {#if s.kind === 'saveFailed'}<p class="s-err" role="alert">{s.message}</p>{/if}
    <Btn class="s-send" {busy} disabled={!canSave(s)} onclick={save}>{t('Weiter')}</Btn>
    <Btn kind="word" quiet disabled={busy} onclick={() => done(false)}>{t('Überspringen')}</Btn>
  </div>
{/if}

{#if adding}<FolderSheet kinds={kindsFor().map((k) => [k, kindName(k)])} {add} close={() => (adding = false)} />{/if}

<style>
  .folder .what {
    flex: 1;
    text-align: left;
    line-height: var(--p-18);
  }

  .what small {
    display: block;
    margin-top: var(--p-2);
    overflow-wrap: anywhere;
  }

  .what b {
    display: flex;
    align-items: center;
    gap: var(--p-4);
  }

  .what b :global(.s-g) {
    --s: var(--p-12);

    color: var(--color-text-tertiary);
  }

  .off b {
    color: var(--color-text-tertiary);
  }

  .no {
    color: var(--color-status-error);
  }
</style>
