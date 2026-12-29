<script lang="ts">
  import { onMount } from 'svelte';
  import State from '#lib/parts/State.svelte';
  import CollectionTile from '#lib/ui/CollectionTile.svelte';
  import Glow from '#lib/ui/Glow.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import ViewSwitch from '#lib/ui/ViewSwitch.svelte';
  import { v1 } from '#lib/api/client';
  import { everyPage } from '#lib/api/every-page';
  import type { Item } from '#lib/api/types';
  import { keepShown, loading, recall, remember, settle, type Load } from '#lib/state/load';
  import { count } from '#lib/format';
  import { t } from '#lib/i18n';

  let view = $state<Load<Item[]>>(loading);
  async function load() {
    view = recall<Item[]>('collections') ?? loading;
    const next = await settle(
      () => everyPage((cursor) => v1.items({ kind: 'collection', recursive: true, limit: 500, cursor })),
      (items) => items.length === 0
    );
    remember('collections', next);
    view = keepShown(view, next);
  }
  onMount(() => void load());
</script>

<svelte:head><title>{t('Sammlungen')} · Swiftly</title></svelte:head>

<Glow hue={49} />
<div class="content pad-top titled barrow" style="gap: 0">
  <div class="libhead">
    <ViewSwitch current="collections" />
    {#if view.kind === 'ready'}<span class="libcount">{count(view.data.length)}</span>{/if}
  </div>
  {#if view.kind === 'ready'}
    <div class="pgrid">
      {#each view.data as c (c.id)}<CollectionTile item={c} />{/each}
    </div>
  {:else}
    <StateView state={view} retry={load}>
      {#snippet skeleton()}
        <div class="pgrid">
          {#each Array(7) as _, n (n)}<div class="tile"><div class="sk pic"></div><div class="sk" style="width: 60%; height: 12px"></div></div>{/each}
        </div>
      {/snippet}
      {#snippet empty()}
        <div class="none"><State n="playlist" title={t('Noch keine Sammlungen')} /></div>
      {/snippet}
    </StateView>
  {/if}
</div>

<style>
  .none {
    padding-top: var(--p-120);
  }
</style>
