<script lang="ts">
  import Icon from '#lib/ui/Icon.svelte';
  import Scrubber from '#lib/player/ui/Scrubber.svelte';
  import { music } from '#lib/state/music-player.svelte';
  import { chapterIndexAt, nextChapterStart, nextRate, rateLabel, SKIP_MS } from '#lib/books-rules';
  import { clock } from '#lib/music-rules';
  import { duration } from '#lib/format';
  import { t } from '#lib/i18n';

  // The controls of the running audiobook: chapter, one line over the whole book, back and forward 30 s, chapters, speed.
  // They drive the one music player in book mode (lib/state/music-player.svelte.ts); nothing here owns an <audio>.
  const book = $derived(music.book);
  const pos = $derived(music.bookMs);
  const total = $derived(book?.totalMs ?? 0);
  const chapters = $derived(book?.chapters ?? []);
  const at = $derived(chapterIndexAt(chapters, pos));
  const busy = $derived(music.status === 'playing' || music.status === 'loading');
  let scrub = $state<number | null>(null);
  const shown = $derived(scrub ?? pos);
</script>

{#if book}
  <div class="bp" role="group" aria-label={t('Gerade am Laufen')}>
    <p class="now" aria-live="off">{at >= 0 ? chapters[at].title : book.title}</p>
    {#if music.status === 'error'}<p class="why" role="alert">{t('Das Hörbuch lässt sich gerade nicht laden.')}</p>{/if}
    <div class="line">
      <Scrubber
        time={shown}
        duration={total / 1000}
        buffered={0}
        onscrub={(on) => !on && (scrub = null)}
        onseek={(sec, final) => {
          if (final) {
            scrub = null;
            music.seekBook(sec * 1000);
          } else scrub = sec * 1000;
        }}
      />
      <div class="times"><span>{clock(shown)}</span><span>{t('noch {time}', { time: duration(Math.max(0, total - shown)) || '0 Min.' })}</span></div>
    </div>
    <div class="row">
      <button class="speed" aria-label={t('Geschwindigkeit {rate}', { rate: rateLabel(music.rate) })} onclick={() => music.setRate(nextRate(music.rate))}>{rateLabel(music.rate)}</button>
      <button class="sec" aria-label={t('Vorheriges Kapitel')} onclick={() => music.chapterStep(-1)}><Icon lucide="skip-back" role="control" filled /></button>
      <button class="sec skip" aria-label={t('30 Sekunden zurück')} onclick={() => music.skipBook(-SKIP_MS)}><Icon lucide="rotate-ccw" role="action" /><span>30</span></button>
      <button class="play" aria-label={busy ? t('Pause') : t('Abspielen')} onclick={() => void music.toggle()}><Icon lucide={busy ? 'pause' : 'play'} role="action" filled /></button>
      <button class="sec skip" aria-label={t('30 Sekunden vor')} onclick={() => music.skipBook(SKIP_MS)}><Icon lucide="rotate-cw" role="action" /><span>30</span></button>
      <button class="sec" disabled={nextChapterStart(chapters, pos) === undefined} aria-label={t('Nächstes Kapitel')} onclick={() => music.chapterStep(1)}><Icon lucide="skip-forward" role="control" filled /></button>
    </div>
  </div>
{/if}

<style>
  .bp {
    display: grid;
    gap: var(--space-3);
    width: 100%;
    max-width: 520px;
  }

  .now {
    margin: 0;
    min-height: 22px;
    font-size: 15px;
    font-weight: 600;
    line-height: 22px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .why {
    margin: 0;
    font-size: 13px;
    color: var(--color-text-secondary);
  }

  .times {
    display: flex;
    justify-content: space-between;
    margin-top: var(--space-2);
    font-size: 13px;
    color: var(--color-text-tertiary);
    font-variant-numeric: tabular-nums;
  }

  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-1);
  }

  button {
    position: relative;
    display: grid;
    place-items: center;
    width: var(--size-tap);
    height: var(--size-tap);
    border-radius: var(--radius-pill);
    color: var(--color-text-primary);
    transition:
      transform var(--motion-press),
      opacity var(--motion-press);
  }

  button:active:not(:disabled) {
    transform: scale(0.92);
  }

  button:disabled {
    opacity: 0.35;
    cursor: default;
  }

  .skip span {
    position: absolute;
    font-size: 9px;
    font-weight: 700;
    line-height: 1;
    font-variant-numeric: tabular-nums;
    pointer-events: none;
  }

  .speed {
    width: auto;
    min-width: var(--size-tap);
    padding: 0 var(--space-2);
    font-size: 14px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    color: var(--color-text-secondary);
  }

  .play {
    width: 56px;
    height: 56px;
    background: var(--color-primary-fill);
    color: var(--color-text-on-primary);
  }

  @media (hover: hover) and (pointer: fine) {
    .play:hover {
      background: var(--color-primary-hover);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    button:active:not(:disabled) {
      transform: none;
    }
  }
</style>
