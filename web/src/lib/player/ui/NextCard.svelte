<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import { t } from '#lib/i18n';

  // The next episode at the bottom right (app: EpisodeCardsView.swift, PlayerNextCard.swift): one glass card, the still and two lines, under
  // them the quiet pill that stays with the credits and the white one that fills up and starts.
  let { title, image, secondsLeft, share, auto = true, onplay, ondismiss }: {
    /** "S1 · F2 · Name" */
    title: string;
    image: string;
    secondsLeft: number;
    /** 0 to 1: how much of the countdown has run */
    share: number;
    /** false = auto play is off: no countdown, the card waits for a click. */
    auto?: boolean;
    onplay: () => void;
    ondismiss: () => void;
  } = $props();
  let broken = $state('');
</script>

<div class="corner"></div>
<div class="card">
  <button class="what" aria-label={t('Nächste Folge starten')} onclick={onplay}>
    <span class="still">{#if image && broken !== image}<img src={image} alt="" onerror={() => (broken = image)} />{/if}</span>
    <span class="lines"><span class="kicker">{t('Nächste Folge')}</span><span class="called">{title}</span></span>
  </button>
  <div class="choices">
    <button class="quiet" onclick={ondismiss}>{t('Abspann')}</button>
    <button class="go num" onclick={onplay}>
      {#if auto}<i style="transform: scaleX({share})"></i>{/if}
      <span><Sign n="play" class="icon" />{auto ? t('In {n} s', { n: secondsLeft }) : t('Abspielen')}</span>
    </button>
  </div>
</div>

<style>
  .corner {
    position: absolute;
    inset: 0;
    background: var(--gradient-card-scrim);
    pointer-events: none;
    animation: fade var(--motion-fade);
  }
  .card {
    position: absolute;
    right: max(var(--player-side), env(safe-area-inset-right));
    bottom: calc(var(--space-4) + env(safe-area-inset-bottom));
    display: flex;
    flex-direction: column;
    gap: var(--player-next-pad);
    width: min(var(--player-next-width), 100% - 2 * var(--player-side));
    padding: var(--player-next-pad);
    border-radius: var(--player-next-radius);
    background: linear-gradient(var(--color-glass-lift), var(--color-glass-lift)), var(--color-glass-tint);
    -webkit-backdrop-filter: var(--player-blur-menu);
    backdrop-filter: var(--player-blur-menu);
    color: var(--color-text-on-glass);
    animation: arrive var(--motion-card-in) 120ms backwards;
  }
  @keyframes arrive {
    from {
      opacity: 0;
      transform: translateX(40px) scale(0.94);
    }
  }
  @keyframes fade {
    from {
      opacity: 0;
    }
  }
  .what {
    display: flex;
    align-items: center;
    gap: var(--player-next-pad);
  }
  .still {
    flex: none;
    width: var(--player-next-thumb-width);
    height: var(--player-next-thumb-height);
    border-radius: var(--player-menu-radius);
    background: var(--player-tile-ground);
    overflow: hidden;
  }
  img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .lines {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .lines span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .kicker {
    font-size: var(--player-menu-small);
    line-height: 1.35;
    font-weight: 600;
    color: var(--player-text-dim);
  }
  .called {
    font-size: var(--player-pill-type);
    line-height: 1.35;
    font-weight: 600;
  }
  .choices {
    display: flex;
    gap: var(--player-gap);
  }
  .choices button {
    position: relative;
    flex: 1;
    height: var(--player-pill-height);
    border-radius: var(--radius-pill);
    font-size: var(--player-pill-type);
    font-weight: 600;
    text-align: center;
    overflow: hidden;
    transition: transform var(--motion-press);
  }
  .choices button:active {
    transform: scale(0.97);
  }
  .quiet {
    background: var(--player-fill-quiet);
  }
  .go {
    background: var(--player-fill-next);
    color: var(--player-ink);
  }
  .go i {
    position: absolute;
    inset: 0;
    background: var(--color-primary-fill);
    transform-origin: left center;
    transition: transform 250ms linear;
  }
  .go span {
    position: relative;
    display: inline-flex;
    align-items: center;
    gap: var(--player-gap);
  }
  .go :global(.icon) {
    width: var(--icon-size-inline);
    height: var(--icon-size-inline);
    scale: var(--player-symbol);
  }
  .what:focus-visible,
  .choices button:focus-visible {
    outline: 2px solid var(--color-accent-base);
    outline-offset: 2px;
  }
  @media (prefers-reduced-motion: reduce) {
    .card {
      animation: fade var(--motion-fade);
    }
    .choices button:active {
      transform: none;
    }
    .go i {
      transition: none;
    }
  }
</style>
