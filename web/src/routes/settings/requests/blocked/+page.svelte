<script lang="ts">
  // Titles nobody may request.
  import { onMount } from 'svelte';
  import { admin, type BlockEntry } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import type { DiscoverCard } from '#lib/api/types';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Field from '#lib/parts/Field.svelte';
  import Row from '#lib/parts/Row.svelte';
  import Sheet from '#lib/parts/Sheet.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import { isBlocked, sortedBlocks } from '#lib/requests';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  let view = $state<Load<BlockEntry[]>>(loading);
  let adding = $state(false);
  async function load() {
    view = loading;
    view = await settle(async () => sortedBlocks(await admin.wishBlocklist()));
  }
  onMount(() => void load());
  const list = $derived(view.kind === 'ready' ? view.data : []);
  const show = (l: BlockEntry[]) => (view = { kind: 'ready', data: sortedBlocks(l) });
  const failed = () => toast(t('Das hat nicht geklappt'), 'warn');

  async function allow(e: BlockEntry) {
    show(list.filter((x) => x.id !== e.id));
    try {
      await admin.wishUnblock(e.id);
    } catch {
      show([...list, e]);
      failed();
    }
  }
  let busy = $state(false);
  async function flip(c: DiscoverCard) {
    const e = list.find((b) => b.kind === c.kind && b.tmdbId === c.tmdbId);
    if (e) return allow(e);
    if (busy) return;
    busy = true;
    try {
      const made = await admin.wishBlock({ kind: c.kind, tmdbId: c.tmdbId, title: c.title });
      show([...list.filter((x) => x.id !== made.id), made]);
    } catch {
      failed();
    }
    busy = false;
  }

  // The search in the outside catalogue; an older answer never replaces a newer one.
  let q = $state('');
  let hits = $state<Load<DiscoverCard[]> | null>(null);
  $effect(() => {
    const words = q.trim();
    if (!adding || words.length < 2) return void (hits = null);
    let old = false;
    const wait = setTimeout(async () => {
      const r = await settle(async () => (await v1.discoverSearch(words)).results.slice(0, 20));
      if (!old) hits = r;
    }, 300);
    return () => {
      old = true;
      clearTimeout(wait);
    };
  });
  const kindWord = (k: string) => (k === 'tv' ? t('Serie') : t('Film'));
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(all)}
    <Cells>
      {#each all as e (e.id)}
        <Cell n="block" title={e.title} sub={[kindWord(e.kind), e.reason].filter(Boolean).join(' · ')}>
          {#snippet tail()}<button type="button" class="s-b" aria-label={t('{title} wieder erlauben', { title: e.title })} onclick={() => void allow(e)}><Sign n="close" /></button>{/snippet}
        </Cell>
      {:else}<Cell tone="nix" title={t('Keine gesperrten Titel')} />{/each}
      <Cell n="plus" tone="add" title={t('Titel sperren')} verb={t('Sperren')} onclick={() => ((q = ''), (adding = true))} />
    </Cells>
  {/snippet}
</Wait>
{#if adding}
  <Sheet title={t('Titel sperren')} close={() => (adding = false)}>
    <Field n="mag" type="search" label={t('Suchen')} bind:value={q} />
    <div class="hits">
      {#if hits?.kind === 'ready'}
        {#each hits.data as c (`${c.kind}${c.tmdbId}`)}<Row kind="pick" title={c.title} sub={[kindWord(c.kind), c.year].filter(Boolean).join(' · ')} on={isBlocked(c, list)} onclick={() => void flip(c)} />{:else}<p class="s-say">{t('Nichts gefunden')}</p>{/each}
      {:else if hits && hits.kind !== 'loading'}<p class="s-say">{t('Hat nicht geklappt')}</p>{/if}
    </div>
    {#snippet end()}<button type="button" onclick={() => (adding = false)}>{t('Fertig')}</button>{/snippet}
  </Sheet>
{/if}

<style>
  /* The sheet keeps its height while the search changes what is in it. */
  .hits {
    height: min(46dvh, 420px);
    overflow: hidden auto;
    overscroll-behavior: contain;
  }
</style>
