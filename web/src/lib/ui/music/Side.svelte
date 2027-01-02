<script lang="ts">
  import { page } from '$app/state';
  import { resolve } from '$app/paths';
  import { onMount, untrack } from 'svelte';
  import { t } from '../../i18n';
  import { songCount, type LibKind, type LibRow } from '../../music-library-rules';
  import { openMenu } from '../../parts/menu';
  import { calm } from '../../parts/motion';
  import Sign from '../../parts/Sign.svelte';
  import { music } from '../../state/music-player.svelte';
  import { sideLibrary as lib } from '../../state/music-library.svelte';
  import Cover from './Cover.svelte';
  import Heart from './Heart.svelte';
  import { addPlaylist } from './new-playlist';
  import Waves from './Waves.svelte';

  // The library in the side bar (app: WideSidebar.swift): its order and a new playlist in the heading, three filters, then one list.
  onMount(() => void lib.load());
  const kinds: [LibKind, string][] = [['playlist', t('Playlists')], ['album', t('Alben')], ['artist', t('Künstler|Viele')]];
  const href = (r: LibRow) => (r.kind === 'playlist' ? resolve('/music/playlist/[id]', { id: r.id }) : r.kind === 'album' ? resolve('/music/album/[id]', { id: r.id }) : resolve('/music/artist/[id]', { id: r.id }));
  const plays = (r: LibRow) => (music.source ? music.source === `${r.kind}:${r.id}` : r.kind === 'album' && music.now?.album?.id === r.id);
  const here = $derived(page.route.id?.startsWith('/music/') ? page.params.id : undefined);
  const sort = (b: HTMLElement) =>
    openMenu(b, {
      title: t('Sortieren'),
      rows: [
        { label: t('Zuletzt hinzugefügt'), on: lib.order === 'newest', pick: () => lib.sortBy('newest') },
        { label: t('Name'), on: lib.order === 'alpha', pick: () => lib.sortBy('alpha') }
      ]
    });
  function pick(b: HTMLElement, k: LibKind) {
    lib.pick(k);
    b.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: calm() ? 'instant' : 'smooth' });
  }
  let list: HTMLElement | undefined = $state();
  function scrolled() {
    if (list && list.scrollTop + list.clientHeight > list.scrollHeight - 900) lib.loadMore();
  }
  // Another filter or order starts at its top; a list that does not fill the bar asks for more.
  $effect(() => {
    void [lib.filter, lib.order];
    if (list) list.scrollTop = 0;
  });
  $effect(() => {
    void lib.rows.length;
    // Only new rows ask again: a page that failed would otherwise be asked for without end.
    untrack(scrolled);
  });
</script>

<section class="s-lib" aria-label={t('Bibliothek')}>
  <div class="s-libhead">
    <a href={resolve('/music/library')} aria-current={page.route.id === '/music/library' ? 'page' : undefined}>{t('Bibliothek')}</a>
    {#if !lib.bare}<button type="button" aria-label={t('Sortieren')} aria-haspopup="menu" aria-expanded="false" onclick={(e) => sort(e.currentTarget)}><Sign n="sort" s={18} /></button>{/if}
    <button type="button" aria-label={t('Neue Playlist')} aria-haspopup="menu" aria-expanded="false" onclick={(e) => addPlaylist(e.currentTarget)}><Sign n="plus" s={18} /></button>
  </div>
  {#if !lib.bare}
    <div class="s-libchips">{#each kinds as [k, name] (k)}<button type="button" class="s-flat" aria-pressed={lib.filter === k} onclick={(e) => pick(e.currentTarget, k)}>{name}</button>{/each}</div>
  {/if}
  <div class="s-liblist" bind:this={list} onscroll={scrolled}>
    {#if lib.view === 'loading'}
      {#each Array(7) as _, i (i)}<div class="s-librow" aria-hidden="true"><span class="s-sk s-art s-c"></span><span class="s-sk s-bar s-c"></span></div>{/each}
    {:else if lib.view === 'failed'}
      <p>{t('Die Bibliothek ließ sich nicht laden.')}</p>
      <button type="button" class="s-again" onclick={() => void lib.load()}>{t('Nochmal versuchen')}</button>
    {:else}
      {#if !lib.filter || lib.filter === 'playlist'}
        <a class="s-librow s-c" href={resolve('/music/liked')} aria-current={page.route.id === '/music/liked' ? 'page' : undefined} class:s-now={music.source === 'liked'}>
          <span class="s-art s-c"><Heart /></span><span class="s-words"><b>{t('Lieblingssongs')}</b><span>{songCount(lib.liked)}</span></span>{#if music.source === 'liked'}<Waves />{/if}
        </a>
      {/if}
      {#each lib.rows as r (r.kind + r.id)}
        {@const on = plays(r)}
        <a class="s-librow s-c" href={href(r)} class:s-now={on} aria-current={here === r.id ? 'page' : undefined}>
          <span class="s-art s-c" class:s-rnd={r.kind === 'artist'}><Cover cover={r.cover} name={r.name} width={96} person={r.kind === 'artist'} /></span>
          <span class="s-words"><b>{r.name}</b><span>{r.line}</span></span>{#if on}<Waves />{/if}
        </a>
      {/each}
      {#if lib.stuck}<button type="button" class="s-again" onclick={() => lib.loadMore()}>{t('Mehr laden')}</button>{/if}
      {#if !lib.rows.length && lib.filter === 'playlist'}<p>{t('Noch keine Playlist')}</p>{/if}
    {/if}
  </div>
</section>
