<script lang="ts">
  import { music } from '../../state/music-player.svelte';
  import * as Q from '../../music-queue';
  import { t } from '../../i18n';
  import type { TrackRow } from '../../api/music';
  import More from './More.svelte';
  import Movable from './Movable.svelte';
  import { songMenu, startMix } from './song-menu';

  // What follows the running song: a press plays a row, the handle (or the arrow keys on it) moves it, "…" and the right click open its menu.
  const now = $derived(Q.current(music.queue));
  const next = $derived(Q.upcoming(music.queue));
  // Thousands may follow: drawn is what somebody scrolls to.
  const PART = 100;
  let drawn = $state(PART);

  const menu = (b: HTMLElement, e: { id: string | number; track: TrackRow }) => songMenu(b, e.track, { more: [{ n: 'minus', label: t('Aus der Warteschlange'), pick: () => music.removeEntry(Number(e.id)) }] });
</script>

{#if next.length > 0}
  <div class="s-qhead"><h3>{t('Als Nächstes')}</h3><button type="button" onclick={() => music.clearUpcoming()}>{t('Leeren')}</button></div>
  <Movable rows={next.slice(0, drawn)} onmove={(id, to) => music.moveEntry(Number(id), to)} onplay={(id) => music.jumpTo(Number(id))} onmenu={menu} />
  {#if next.length > drawn}<More at={drawn} more={() => (drawn += PART)} />{/if}
{:else}
  <div class="s-none"><b>{t('Danach kommt nichts mehr')}</b>{#if now}<button type="button" class="s-again" onclick={() => void startMix(now.track.id)}>{t('Mix starten')}</button>{/if}</div>
{/if}
