<script lang="ts">
  import { t } from '../../i18n';
  import { clock } from '../../music-rules';
  import Slide from '../../parts/Slide.svelte';
  import { music } from '../../state/music-player.svelte';

  // The line of the song with the time played and the time left. An audiobook: over the whole book, not over one file.
  const pos = $derived(music.book ? music.bookMs : music.positionMs);
  const dur = $derived(music.book ? music.book.totalMs : music.durationMs);
  let pulled = $state<number | null>(null);
  const at = $derived(pulled === null ? Math.min(pos, dur || pos) : pulled * dur);
  const to = (v: number) => (music.book ? music.seekBook(v * dur) : music.seek(v * dur));
</script>

<div class="s-time" class:s-long={dur >= 3_600_000}>
  <span>{clock(at)}</span>
  <Slide label={t('Abspielstelle')} value={dur > 0 ? pos / dur : 0} say={(v) => clock(v * dur)} step={dur > 0 ? 10_000 / dur : 0.05} onmove={(v) => (pulled = v)} onset={to} />
  <span>{dur > 0 ? `−${clock(Math.max(0, dur - at))}` : ''}</span>
</div>
