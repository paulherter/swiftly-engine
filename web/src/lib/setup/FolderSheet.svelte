<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, v1 } from '#lib/api/client';
  import type { FolderKind } from '#lib/api/import';
  import Btn from '#lib/parts/Btn.svelte';
  import Field from '#lib/parts/Field.svelte';
  import Lab from '#lib/parts/Lab.svelte';
  import Row from '#lib/parts/Row.svelte';
  import Sheet from '#lib/parts/Sheet.svelte';
  import { t } from '#lib/i18n';
  import { browseListing, browseLoaded, upTarget, type Browse } from './wizard';

  // Choosing a folder of the server: pick your way through the ones it lists (GET /setup/browse), or type the path.
  // `add` takes it or says why not; `picked`: the server itself listed this folder.
  let { kinds, add, close }: { kinds: [FolderKind, string][]; add: (path: string, kind: FolderKind, picked: boolean) => Promise<string>; close: () => void } = $props();
  let b = $state<Browse>({ kind: 'loading', path: null });
  let path = $state('');
  // svelte-ignore state_referenced_locally -- where it starts
  let kind = $state<FolderKind>(kinds[0][0]);
  let problem = $state('');
  let busy = $state(false);

  async function open(to: string | null) {
    b = { kind: 'loading', path: to };
    path = to ?? '';
    problem = '';
    try {
      b = browseLoaded(await v1.browse(to));
    } catch (e) {
      b = { kind: 'error', path: to, message: e instanceof ApiError && e.kind === 'offline' ? t('Server antwortet nicht') : t('Diesen Ordner kann Swiftly nicht öffnen.') };
    }
  }
  onMount(() => void open(null));
  const listing = $derived(browseListing(b));
  const up = $derived(listing ? upTarget(listing) : undefined);

  async function done() {
    if (!path.trim() || busy) return;
    busy = true;
    problem = await add(path, kind, listing?.path === path);
    busy = false;
    if (!problem) close();
  }
</script>

<Sheet title={t('Ordner hinzufügen')} {close}>
  <form onsubmit={(e) => (e.preventDefault(), void done())}>
    <Lab name={t('Ordner')}><Field n="folder" label={t('Ordner')} placeholder="/media/filme" autocapitalize="none" spellcheck="false" bind:value={() => path, (v) => ((path = v), (problem = ''))} /></Lab>
    {#if problem}<p class="s-err bad" role="alert">{problem}</p>{/if}
    <div class="list" aria-busy={b.kind === 'loading'}>
      {#if b.kind === 'loading'}<div class="mid"><i class="s-spin" aria-label={t('Wir suchen deine Ordner')}></i></div>
      {:else if b.kind === 'error'}
        <div class="mid" role="alert"><p>{b.message}</p><Btn kind="word" onclick={() => open(b.kind === 'error' ? b.path : null)}>{t('Nochmal versuchen')}</Btn></div>
      {:else}
        {#if up !== undefined}<Row n="up" title={t('Eine Ebene hoch')} onclick={() => open(up)} />{/if}
        {#each b.listing.entries as e (e.path)}
          <Row n="folder" title={e.name} sub={e.readable ? undefined : t('Swiftly darf diesen Ordner nicht lesen.')} disabled={!e.readable} onclick={() => open(e.path)} />
        {/each}
      {/if}
    </div>
    <Lab name={t('Art')}>
      <div class="s-caps wrap" role="radiogroup" aria-label={t('Art')}>{#each kinds as [k, word] (k)}<button type="button" role="radio" aria-checked={kind === k} onclick={() => (kind = k)}>{word}</button>{/each}</div>
    </Lab>
  </form>
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="button" disabled={!path.trim() || busy} aria-busy={busy} onclick={() => void done()}>{t('Hinzufügen')}</button>
  {/snippet}
</Sheet>

<style>
  /* One height for all folders: the row of words below never jumps. */
  .list {
    height: var(--p-210);
    margin-bottom: var(--p-14);
    overflow-y: auto;
    overscroll-behavior: contain;
  }

  .mid {
    display: grid;
    place-content: center;
    justify-items: center;
    height: 100%;
    color: var(--color-text-secondary);
  }

  .wrap {
    flex-wrap: wrap;
  }

  .bad {
    padding: 0 var(--p-20) var(--p-14);
    text-align: left;
  }
</style>
