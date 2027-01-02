<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import AppCard from '#lib/ui/AppCard.svelte';
  import Art from '#lib/ui/Art.svelte';
  import Side from '#lib/ui/music/Side.svelte';
  import ProductSwitch from '#lib/ui/ProductSwitch.svelte';
  import { page } from '$app/state';
  import { resolve } from '$app/paths';
  import { afterNavigate } from '$app/navigation';
  import { t } from '../i18n';
  import { hasPicture } from '../home-rules';
  import { navRows, isOn } from '../nav.svelte';
  import { news } from '../state/library-news.svelte';
  import { bookmarks } from '../state/bookmarks.svelte';
  import { appCards } from '../state/app-cards.svelte';
  import { musicFlag } from '../state/music.svelte';

  // The side bar of a wide window, as in the Mac app: the switch, the areas, the watch list below them.
  let { music }: { music: boolean } = $props();
  afterNavigate((n) => void (n.shallow || bookmarks.refresh()));
</script>

<aside class="side s-page" class:has-app={appCards.shows(music)}>
  {#if musicFlag.pages || music}<div class="sw"><ProductSwitch {music} /></div>{/if}
  <nav class="nav" aria-label={t('Bereiche')}>
    {#each navRows(music).filter((r) => r.id !== '/music/library') as r (r.id)}
      {@const on = isOn(r.id)}
      <a class="s-c" aria-current={on ? 'page' : undefined} href={r.href}><Sign n={on && r.lit ? r.lit : r.sign} />{r.label}</a>
    {/each}
  </nav>
  {#if music}<Side />{:else}
    <div class="marks">
      <a class="mhead s-c" href={resolve('/watchlist')} aria-current={page.route.id === '/watchlist' ? 'page' : undefined}>{t('Merkliste')}<Sign n="right" s={14} /></a>
      {#each news.still(bookmarks.items) as i (i.id)}
        <a class="lib s-c" href={resolve('/item/[id]', { id: i.id })}>
          <span class="cover s-c"><Art has={hasPicture(i.images, 'primary')} id={i.id} kind="primary" width={96} of={i} symbol={i.kind === 'series' ? 'tv' : 'film'} color={i.images?.primary?.color} /></span>
          <span class="two"><b>{i.title}</b><span>{[i.kind === 'series' ? t('Serie') : t('Film'), i.year].filter(Boolean).join(' · ')}</span></span>
        </a>
      {/each}
    </div>
  {/if}
  <AppCard {music} />
</aside>

<style>
  .side {
    position: fixed;
    z-index: 6;
    inset: 0 auto 0 0;
    display: flex;
    flex-direction: column;
    width: var(--side-w);
    padding: var(--p-16) var(--p-12) 0;
  }

  /* While the bar gets narrower its ground reaches as far as it did (side-glide.ts). */
  .side::before {
    content: '';
    position: absolute;
    z-index: -1;
    inset: 0;
    background: var(--color-surface-control);
  }

  :global([data-glide]) .side::before {
    right: calc(-1 * var(--p-88));
  }

  :global([data-glide][data-half='music']) .side::before {
    right: 0;
  }

  .sw {
    flex: none;
    width: calc(var(--side-w) - 2 * var(--p-12));
    margin-bottom: var(--p-16);
  }

  .nav {
    display: grid;
    flex: none;
    gap: var(--p-2);
  }

  .nav a {
    --r: var(--r-row);

    display: flex;
    align-items: center;
    gap: var(--p-12);
    height: var(--p-44);
    padding: 0 var(--p-12);
    font-size: var(--p-16);
    font-weight: 500;
    line-height: var(--p-20);
    letter-spacing: 0;
    color: var(--color-text-secondary);
    transition:
      color var(--time-quick) var(--ease-spring),
      background-color var(--time-quick) var(--ease-spring);
  }

  .nav a[aria-current] {
    background: var(--color-overlay-selected);
    color: var(--color-text-primary);
  }

  .nav a[aria-current] :global(.s-g) {
    color: var(--color-accent-base);
  }

  .marks {
    flex: 0 1 auto;
    margin: var(--p-12) calc(-1 * var(--p-4)) 0;
    padding-bottom: var(--p-12);
    overflow: hidden auto;
    overscroll-behavior: contain;
    scrollbar-width: none;
  }

  .marks::-webkit-scrollbar {
    display: none;
  }

  :global(.page.music) > .side .marks {
    margin-bottom: var(--size-music-bar);
  }

  /* The list ends above the card, so nothing lies under it; in a low window the list has the whole bar. */
  @media (min-height: 641px) {
    .has-app .marks,
    :global(.page.music) > .has-app .marks,
    .has-app > :global(.s-lib .s-liblist) {
      margin-bottom: calc(var(--p-60) + 2 * var(--p-12));
    }

    :global(.page.music.music-half) > .has-app > :global(.s-lib .s-liblist) {
      margin-bottom: calc(var(--p-88) + var(--p-60) + 2 * var(--p-12));
    }
  }

  .marks > a {
    --r: var(--r-row);

    width: 100%;
    transition: background-color var(--time-quick);
  }

  .mhead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    height: var(--p-44);
    padding: 0 var(--p-8);
    font-size: var(--p-13);
    font-weight: 600;
    line-height: var(--p-16);
    color: var(--color-text-tertiary);
  }

  .mhead[aria-current] {
    color: var(--color-text-primary);
  }

  .lib {
    display: flex;
    align-items: center;
    gap: var(--p-12);
    height: var(--p-64);
    padding: 0 var(--p-8);
  }

  .cover {
    --r: var(--r-s);
    --icon: var(--p-16);

    position: relative;
    display: grid;
    flex: none;
    place-items: center;
    width: var(--p-36);
    height: var(--p-54);
    overflow: hidden;
    background: var(--color-surface-raised);
    color: var(--color-text-tertiary);
  }

  .cover :global(img) {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
    opacity: 0;
    transition: opacity var(--time-quick);
  }

  .cover :global(img.loaded) {
    opacity: 1;
  }

  .two {
    flex: 1;
  }

  .two b,
  .two > span {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .two b {
    font-size: var(--p-15);
    font-weight: 600;
    line-height: var(--p-18);
    letter-spacing: 0.14px;
  }

  .two > span {
    margin-top: var(--p-2);
    font-size: var(--p-13);
    line-height: var(--p-16);
    color: var(--color-text-tertiary);
  }

  .nav a:active,
  .marks > a:active,
  .nav a[data-going],
  .marks > a[data-going] {
    background: var(--color-overlay-focus);
    transition-duration: 0s;
  }

  @media (hover: hover) {
    .nav a:not([aria-current]):hover {
      background: var(--color-overlay-hover);
      color: var(--color-text-primary);
    }

    .marks > a:hover {
      background: var(--color-overlay-hover);
    }
  }

  @media (max-width: 759px) {
    .side {
      display: none;
    }
  }
</style>
