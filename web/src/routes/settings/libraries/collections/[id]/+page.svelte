<script lang="ts">
  import { goto } from '#lib/settings/go';
  import { here } from '#lib/settings/here.svelte';
  import { onMount } from 'svelte';
  import { admin } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import { everyPage } from '#lib/api/every-page';
  import { errorText } from '#lib/api/error-text';
  import type { Item } from '#lib/api/types';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Field from '#lib/parts/Field.svelte';
  import Row from '#lib/parts/Row.svelte';
  import Sheet from '#lib/parts/Sheet.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';
  import { href } from '#lib/settings/pages';
  import { place } from '#lib/settings/place.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import Art from '#lib/ui/Art.svelte';

  const id = here.at?.params.id ?? '';
  let name = $state('');
  let view = $state<Load<Item[]>>(loading);
  let sheet = $state<'name' | 'add' | null>(null);
  const failed = () => toast(t('Das hat nicht geklappt'), 'warn');
  async function load() {
    view = loading;
    view = await settle(async () => {
      const [own, titles] = await Promise.all([v1.item(id), everyPage((cursor) => v1.collectionItems(id, { limit: 500, cursor }))]);
      name = own.title;
      return titles;
    });
  }
  onMount(() => void load());
  $effect(() => {
    if (name) place.title = name;
  });

  async function rename(v: Record<string, string>) {
    try {
      await admin.collectionRename(id, v.name.trim());
      name = v.name.trim();
    } catch (e) {
      return errorText(e);
    }
  }
  async function drop() {
    if (!(await ask(t('„{name}“ löschen?', { name }), t('Löschen'), { text: t('Die Titel darin bleiben auf deinem Server.') }))) return;
    try {
      await admin.collectionDelete(id);
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      void goto(href('libraries/collections'), { replace: true });
    } catch {
      failed();
    }
  }

  /** In or out; it shows at once and goes back when the server refuses. */
  async function flip(m: Item) {
    if (view.kind !== 'ready') return;
    const was = view.data;
    const has = was.some((x) => x.id === m.id);
    view = { kind: 'ready', data: has ? was.filter((x) => x.id !== m.id) : [...was, m] };
    try {
      await (has ? admin.collectionRemove(id, [m.id]) : admin.collectionAdd(id, [m.id]));
    } catch {
      if (view.kind === 'ready') view = { kind: 'ready', data: has ? [...view.data, m] : view.data.filter((x) => x.id !== m.id) };
      failed();
    }
  }

  // Titles to add: the newest ones, or what the search finds. An older answer never replaces a newer one.
  let q = $state('');
  let hits = $state<Load<Item[]>>(loading);
  $effect(() => {
    if (sheet !== 'add') return;
    const words = q.trim();
    const stop = new AbortController();
    const wait = setTimeout(
      async () => {
        const r = await settle(async () => {
          if (words.length < 2) return (await v1.items({ kind: 'movie,series', recursive: true, limit: 30, sort: 'latest' })).items;
          const found = await v1.search(words, stop.signal);
          return [...found.movies, ...found.series];
        });
        if (!stop.signal.aborted) hits = r;
      },
      words ? 250 : 0
    );
    return () => {
      clearTimeout(wait);
      stop.abort();
    };
  });
  const line = (m: Item) => [m.kind === 'series' ? t('Serie') : t('Film'), m.year].filter(Boolean).join(' · ');
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(titles)}
    <Cells title={t('Titel|mehrere')}>
      {#each titles as m (m.id)}
        <Cell title={m.title} sub={line(m)}>
          {#snippet head()}<span class="s-mini-p s-c"><Art id={m.id} kind="primary" width={120} has={!!m.image} symbol={m.kind === 'series' ? 'tv' : 'film'} /></span>{/snippet}
          {#snippet tail()}<button type="button" class="s-b" aria-label={t('{name} entfernen', { name: m.title })} onclick={() => void flip(m)}><Sign n="close" /></button>{/snippet}
        </Cell>
      {:else}<Cell tone="nix" title={t('Noch keine Titel')} />{/each}
      <Cell n="plus" tone="add" title={t('Titel hinzufügen')} onclick={() => ((q = ''), (sheet = 'add'))} />
    </Cells>
    <Cells>
      <Cell n="pencil" title={t('Umbenennen')} onclick={() => (sheet = 'name')} />
      <Cell n="trash" tone="kill" title={t('Sammlung löschen')} verb={t('Löschen')} onclick={() => void drop()} />
    </Cells>
    {#if sheet === 'add'}
      <Sheet title={t('Titel hinzufügen')} close={() => (sheet = null)}>
        <Field n="mag" type="search" label={t('Suchen')} bind:value={q} />
        <div class="hits">
          {#if hits.kind === 'ready'}
            {#each hits.data as m (m.id)}<Row kind="pick" title={m.title} sub={line(m)} on={titles.some((x) => x.id === m.id)} onclick={() => void flip(m)} />{:else}<p class="s-say">{t('Nichts gefunden')}</p>{/each}
          {:else if hits.kind !== 'loading'}<p class="s-say">{t('Hat nicht geklappt')}</p>{/if}
        </div>
        {#snippet end()}<button type="button" onclick={() => (sheet = null)}>{t('Fertig')}</button>{/snippet}
      </Sheet>
    {/if}
  {/snippet}
</Wait>
{#if sheet === 'name'}<Form title={t('Umbenennen')} ok={t('Speichern')} fields={[{ key: 'name', label: t('Name'), value: name }]} save={rename} close={() => (sheet = null)} />{/if}

<style>
  /* The sheet keeps its height while the search changes what is in it. */
  .hits {
    height: min(46dvh, 420px);
    overflow: hidden auto;
    overscroll-behavior: contain;
  }
</style>
