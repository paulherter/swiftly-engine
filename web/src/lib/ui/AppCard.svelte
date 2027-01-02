<script lang="ts">
  import { onMount } from 'svelte';
  import { asset } from '$app/paths';
  import { lang, t } from '../i18n';
  import { appName, appPlace } from '../links';
  import { calm, motion } from '../parts/motion';
  import Sign from '../parts/Sign.svelte';
  import { appCards } from '../state/app-cards.svelte';

  // Where to get the app of this half: at the foot of the side bar, on a phone as the last thing of the start page (`row`).
  // Closed it is gone for this account; the profile menu keeps the way.
  let { music, row = false }: { music: boolean; row?: boolean } = $props();
  onMount(() => appCards.ask());
  const place = $derived(appPlace(music ? 'music' : 'player', navigator.userAgent, lang === 'de'));
  let card: HTMLElement | undefined = $state();

  async function close(e: MouseEvent) {
    // By the keyboard: what stands before the card takes the focus, or it would start over at the top of the page.
    if (!e.detail) {
      const all = [...(card?.parentElement?.querySelectorAll<HTMLElement>('a[href], button:not(:disabled)') ?? [])];
      all[all.findIndex((x) => card?.contains(x)) - 1]?.focus({ preventScroll: true });
    }
    const of = music;
    await card?.animate({ opacity: 0, transform: calm() ? 'none' : 'scale(0.97)' }, motion('fade')).finished.catch(() => undefined);
    appCards.close(of);
  }
</script>

{#if appCards.shows(music)}
  <div class="app s-c" class:row bind:this={card}>
    <a class="s-c" href={place.href} target="_blank" rel="noopener noreferrer">
      <img class="s-c" src={asset(music ? 'app-music.png' : 'app-player.png')} alt="" width="36" height="36" />
      <span><b>{appName(music)}</b>{' '}<small>{place.loads ? t('Laden') : t('Ansehen|Verb')}</small></span>
    </a>
    <button type="button" class="s-press" aria-label={t('Ausblenden')} title={t('Ausblenden')} onclick={close}><Sign n="close" s={14} /></button>
  </div>
{/if}

<style>
  .app {
    --r: var(--r-row);

    position: absolute;
    inset: auto var(--p-12) var(--p-12);
    display: flex;
    align-items: center;
    height: var(--p-60);
    background: var(--color-surface-raised);
    animation: s-fade var(--motion-select);
    transition: translate var(--time-emph) var(--ease-spring);
  }

  /* Music plays: its bar lies over the foot of the side bar, and the card floats above it. */
  :global(.page.music.music-half) .app:not(.row) {
    translate: 0 calc(-1 * var(--p-88));
  }

  a {
    --r: var(--r-row);

    display: flex;
    flex: 1;
    align-items: center;
    gap: var(--p-10);
    min-width: 0;
    height: 100%;
    padding-left: var(--p-10);
    transition: background-color var(--time-quick);
  }

  img {
    --r: var(--r-s);

    flex: none;
    width: var(--p-36);
    height: var(--p-36);
  }

  span {
    min-width: 0;
  }

  b,
  small {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  b {
    font-size: var(--p-14);
    font-weight: 600;
    line-height: var(--p-18);
  }

  small {
    margin-top: var(--p-2);
    font-size: var(--p-13);
    line-height: var(--p-16);
    color: var(--color-text-secondary);
  }

  button {
    display: grid;
    flex: none;
    place-items: center;
    width: var(--p-36);
    height: 100%;
    color: var(--color-text-tertiary);
  }

  .row {
    display: none;
  }

  a:active {
    background: var(--color-overlay-focus);
    transition-duration: 0s;
  }

  @media (hover: hover) {
    a:hover {
      background: var(--color-overlay-hover);
    }

    button:hover {
      color: var(--color-text-primary);
    }
  }

  @media (max-height: 640px) {
    .app:not(.row) {
      display: none;
    }
  }

  @media (max-width: 759px) {
    .row {
      position: relative;
      inset: auto;
      display: flex;
      height: var(--p-64);
      background: var(--color-surface-group);
    }

    /* The rows of the start page end with the names of their tiles. */
    :global(.rows) > .row {
      margin-top: var(--p-16);
    }

    .row button {
      width: var(--p-52);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .app {
      transition: none;
    }
  }
</style>
