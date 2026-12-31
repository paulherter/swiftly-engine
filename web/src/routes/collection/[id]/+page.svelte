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
  import { collectionPage } from '#lib/pages';
  import { Visit } from '#lib/state/visit.svelte';
  import { t } from '#lib/i18n';

  const visit = new Visit(collectionPage, () => page.params.id ?? '');
  const view = $derived(visit.view);
  // Until the title is there the colour one comes from stays; then the page of the title says its own.
  stands(() => (view.kind === 'loading' || view.kind === 'ready' ? undefined : plain));
  const id = $derived(visit.id);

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
    <StateView state={view} retry={visit.load}>
      {#snippet skeleton()}
        <div class="sk" style="width: 260px; max-width: 100%; height: 28px"></div>
        <div class="pgrid">
          {#each Array(6) as _, n (n)}<div class="tile"><div class="sk pic"></div><div class="sk" style="width: 60%; height: 12px"></div></div>{/each}
        </div>
      {/snippet}
    </StateView>
  </div>
{/if}
