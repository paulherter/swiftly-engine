<script lang="ts">
  import { page } from '$app/state';
  import { resolve } from '$app/paths';
  import Btn from '#lib/parts/Btn.svelte';
  import State from '#lib/parts/State.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import Tile from '#lib/ui/Tile.svelte';
  import TitlePage from '#lib/title/TitlePage.svelte';
  import { plain, stands } from '#lib/state/ground.svelte';
  import { v1 } from '#lib/api/client';
  import type { Item } from '#lib/api/types';
  import { collectionLine, wideOf } from '#lib/list-rules';
  import { settle, loading, type Load } from '#lib/state/load';
  import { t } from '#lib/i18n';

  type Data = { collection: Item; items: Item[]; total: number };
  let view = $state<Load<Data>>(loading);
  // Until the title is there the colour one comes from stays; then the page of the title says its own.
  stands(() => (view.kind === 'loading' || view.kind === 'ready' ? undefined : plain));
  const id = $derived(page.params.id ?? '');

  async function fetchData(i: string): Promise<Data> {
    const [collection, members] = await Promise.all([v1.item(i), v1.collectionItems(i, { limit: 500 })]);
    // Oldest first, like a film series is watched.
    const items = [...members.items].sort((a, b) => (a.year ?? 9999) - (b.year ?? 9999) || a.sortTitle.localeCompare(b.sortTitle));
    return { collection, items, total: members.total };
  }
  async function load() {
    const i = id;
    view = loading;
    const r = await settle(() => fetchData(i));
    if (i === id) view = r;
  }
  $effect(() => {
    void id;
    void load();
  });
  const title = $derived(view.kind === 'ready' ? view.data.collection.title : '');
</script>

<svelte:head><title>{title ? `${title} · ` : ''}Swiftly</title></svelte:head>

{#if view.kind === 'ready'}
  {@const d = view.data}
  {@const first = d.items.find((i) => i.files.length > 0)}
  {#snippet play()}{#if first}<Btn full n="play" href={resolve('/play/[id]', { id: first.id })}>{t('Abspielen')}</Btn>{/if}{/snippet}
  <TitlePage name={title} meta={collectionLine(d.items, d.total)} picture={wideOf([d.collection, ...d.items])} tint={d.items.length ? null : 220} act={first ? play : undefined} text={d.collection.overview}>
    {#if d.items.length}
      <div class="pgrid">{#each d.items as i (i.id)}<Tile item={i} />{/each}</div>
    {:else}
      <State n="playlist" title={t('Hier ist noch nichts')} />
    {/if}
  </TitlePage>
{:else}
  <div class="content pad-top">
    <StateView state={view} retry={load}>
      {#snippet skeleton()}
        <div class="sk" style="width: 260px; max-width: 100%; height: 28px"></div>
        <div class="pgrid">
          {#each Array(6) as _, n (n)}<div class="tile"><div class="sk pic"></div><div class="sk" style="width: 60%; height: 12px"></div></div>{/each}
        </div>
      {/snippet}
    </StateView>
  </div>
{/if}
