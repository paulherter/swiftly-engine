<script lang="ts">
  import { resolve } from '$app/paths';
  import Btn from '#lib/parts/Btn.svelte';
  import State from '#lib/parts/State.svelte';
  import { toast } from '#lib/parts/toast';
  import { openMenu } from '#lib/parts/menu';
  import OutTile from '#lib/ui/OutTile.svelte';
  import Shelf from '#lib/ui/Shelf.svelte';
  import { requestsApi, type WatchTitle } from '#lib/api/requests';
  import { count } from '#lib/format';
  import { t } from '#lib/i18n';

  // What a person keeps for later: titles of this server, and below them those it does not have yet.
  let outside = $state<WatchTitle[]>([]);
  // Reading the list marks what has come meanwhile: the shelf above reads again.
  let came = $state('');
  $effect(() => {
    requestsApi.watchlist().then(
      (l) => {
        outside = l.filter((w) => !w.itemId);
        came = l.flatMap((w) => w.itemId ?? []).join();
      },
      () => (outside = [])
    );
  });
  async function drop(w: WatchTitle) {
    try {
      await requestsApi.watchRemove(w.kind, w.tmdbId);
      outside = outside.filter((x) => x !== w);
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const menu = (el: HTMLElement, w: WatchTitle) => openMenu(el, { title: w.title, rows: [{ n: 'bookmarkF', label: t('Nicht mehr merken'), pick: () => void drop(w) }] });
</script>

<svelte:head><title>{t('Merkliste')} · Swiftly</title></svelte:head>

{#key came}
<Shelf base={{ favorite: true, kind: 'movie,series', recursive: true }} hue={320} bare={!outside.length}>
  {#snippet title()}<h1 class="libtitle">{t('Merkliste')}</h1>{/snippet}
  {#snippet empty()}
    {#if !outside.length}<div class="none"><State n="bookmarkO" title={t('Deine Merkliste ist leer')}>{#snippet ways()}<Btn compact href={resolve('/library/[kind]', { kind: 'movies' })}>{t('Filme ansehen')}</Btn>{/snippet}</State></div>{/if}
  {/snippet}
  {#if outside.length}
    <div class="s-res s-more"><h2>{t('Nicht auf deinem Server')}</h2><small>{count(outside.length)}</small></div>
    <div class="pgrid">
      {#each outside as w (w.kind + w.tmdbId)}<OutTile title={w} request={w.request} menu={(el) => menu(el, w)} />{/each}
    </div>
  {/if}
</Shelf>
{/key}

<style>
  .none {
    display: grid;
    min-height: calc(100dvh - var(--p-240));
    place-content: center;
  }
</style>
