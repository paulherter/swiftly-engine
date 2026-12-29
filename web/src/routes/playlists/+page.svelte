<script lang="ts">
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { onMount } from 'svelte';
  import Btn from '#lib/parts/Btn.svelte';
  import State from '#lib/parts/State.svelte';
  import Glow from '#lib/ui/Glow.svelte';
  import NameSheet from '#lib/ui/NameSheet.svelte';
  import PlaylistTile from '#lib/ui/PlaylistTile.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import ViewSwitch from '#lib/ui/ViewSwitch.svelte';
  import { v1 } from '#lib/api/client';
  import type { Playlist } from '#lib/api/playlists';
  import { settle, loading, type Load } from '#lib/state/load';
  import { count } from '#lib/format';
  import { t } from '#lib/i18n';

  let view = $state<Load<Playlist[]>>(loading);
  let naming = $state(false);

  async function load() {
    view = loading;
    view = await settle(
      () => v1.playlists().then((l) => l.filter((x) => x.media === 'video').sort((a, b) => b.updatedAt - a.updatedAt)),
      (l) => l.length === 0
    );
  }
  onMount(() => void load());

  async function create(name: string) {
    const p = await v1.createPlaylist(name);
    await goto(resolve('/playlist/[id]', { id: p.id }));
  }
</script>

<svelte:head><title>{t('Wiedergabelisten')} · Swiftly</title></svelte:head>

<Glow hue={49} />
<div class="content pad-top titled barrow" style="gap: 0">
  <div class="libhead">
    <!-- With lists there is no button on the page: a new one starts in the menu of the title. -->
    <ViewSwitch current="playlists" more={[{ n: 'plus', label: t('Neue Wiedergabeliste'), pick: () => (naming = true) }]} />
    {#if view.kind === 'ready'}<span class="libcount">{count(view.data.length)}</span>{/if}
  </div>
  {#if view.kind === 'ready'}
    <div class="pgrid">
      {#each view.data as l (l.id)}<PlaylistTile list={l} />{/each}
    </div>
  {:else}
    <StateView state={view} retry={load}>
      {#snippet skeleton()}
        <div class="pgrid" aria-label={t('Wiedergabelisten werden geladen')}>
          {#each Array(6) as _, n (n)}<div class="tile"><div class="sk pic"></div><div class="sk" style="width: 60%; height: 12px"></div></div>{/each}
        </div>
      {/snippet}
      {#snippet empty()}
        <div class="none">
          <State n="playlist" title={t('Noch keine Wiedergabelisten')}>{#snippet ways()}<Btn kind="side" compact n="plus" onclick={() => (naming = true)}>{t('Neue Wiedergabeliste')}</Btn>{/snippet}</State>
        </div>
      {/snippet}
    </StateView>
  {/if}
</div>

{#if naming}<NameSheet title={t('Neue Wiedergabeliste')} action={t('Anlegen')} save={create} close={() => (naming = false)} />{/if}

<style>
  .none {
    padding-top: var(--p-120);
  }
</style>
