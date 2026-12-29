<script lang="ts">
  import { nextChapterStart } from '../../books-rules';
  import { t } from '../../i18n';
  import * as Q from '../../music-queue';
  import Sign from '../../parts/Sign.svelte';
  import { music } from '../../state/music-player.svelte';

  // Shuffle, back, play or pause, next, repeat: in the bar and in the full player; the sizes come from the place (parts/music.css).
  const q = $derived(music.queue);
  // An audiobook goes by chapters; shuffle and repeat do not exist there.
  const canNext = $derived(music.book ? nextChapterStart(music.book.chapters, music.bookMs) !== undefined : Q.nextEntry(q) !== undefined || Q.repeatsCurrent(q));
  const runs = $derived(music.status === 'playing' || music.status === 'loading');
  const again = $derived(q.repeat === 'off' ? t('Wiederholen aus') : q.repeat === 'all' ? t('Alles wiederholen') : t('Song wiederholen'));
</script>

<div class="s-moves">
  {#if !music.book}<button type="button" class="s-b s-extra" class:s-on={q.shuffled} aria-pressed={q.shuffled} aria-label={t('Zufall')} onclick={() => music.toggleShuffle()}><Sign n="shuffle" /></button>{/if}
  <button type="button" class="s-b s-skip" aria-label={t('Zurück')} onclick={() => music.previous()}><Sign n="prev" /></button>
  <button type="button" class="s-b s-go" aria-label={runs ? t('Pause') : t('Abspielen')} onclick={() => void music.toggle()}><Sign n={runs ? 'pause' : 'play'} /></button>
  <button type="button" class="s-b s-skip" disabled={!canNext} aria-label={t('Weiter')} onclick={() => music.next()}><Sign n="next" /></button>
  {#if !music.book}<button type="button" class="s-b s-extra" class:s-on={q.repeat !== 'off'} aria-pressed={q.repeat !== 'off'} aria-label={again} onclick={() => music.cycleRepeat()}><Sign n={q.repeat === 'one' ? 'repeat1' : 'repeat'} /></button>{/if}
</div>
