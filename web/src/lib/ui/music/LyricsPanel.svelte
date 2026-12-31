<script lang="ts">
  import { tick } from 'svelte';
  import { t } from '../../i18n';
  import { calm, readMotion } from '../../parts/motion';
  import { lyrics } from '../../state/lyrics.svelte';
  import { music } from '../../state/music-player.svelte';

  // The lyrics of the running song. With times the line sung now is white and the list follows it (a press on a line jumps there);
  // a wheel or a finger on the list stops the following for a few seconds.
  lyrics.follow();
  const id = $derived(music.now?.id);
  let box = $state<HTMLElement>();
  let lines = $state<HTMLElement>();
  let paused = 0;
  let ride: Animation | undefined;

  // The list stands at its new place at once and the lines glide there from where they were on the screen: the browser moves them by
  // itself, so it is soft in every one of them, and it runs with the same curve as the light on the line (music.css, --lyric-glide).
  const shift = () => (ride && lines ? new DOMMatrixReadOnly(getComputedStyle(lines).transform).m42 : 0);
  function follow(smooth: boolean) {
    const el = lines?.querySelector<HTMLElement>('[aria-current="true"]');
    if (!box || !lines || !el) return;
    const was = box.scrollTop - shift();
    ride?.cancel();
    ride = undefined;
    box.scrollTop = Math.max(0, lines.offsetTop + el.offsetTop - (box.clientHeight - el.offsetHeight) / 3);
    const way = box.scrollTop - was;
    if (!smooth || calm() || Math.abs(way) < 1) return;
    const { ms, curve } = readMotion(getComputedStyle(lines).getPropertyValue('--lyric-glide'));
    const mine = lines.animate({ transform: [`translateY(${way}px)`, 'none'] }, { duration: ms, easing: CSS.supports('transition-timing-function', curve) ? curve : 'ease-out' });
    ride = mine;
    mine.onfinish = () => ride === mine && (ride = undefined);
  }
  /** With these the browser scrolls the list; with the space bar too, unless it presses a line. */
  const KEYS = new Set(['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End']);
  // A hand on the list, or a key, takes it over where it is at this moment.
  function hold() {
    paused = Date.now() + 3500;
    if (!ride || !box) return;
    const at = box.scrollTop - shift();
    ride.cancel();
    ride = undefined;
    box.scrollTop = at;
  }
  let last = -2;
  $effect(() => {
    void id;
    last = -2;
    ride?.cancel();
    ride = undefined;
    if (box) box.scrollTop = 0;
  });
  $effect(() => {
    const c = lyrics.current;
    if (c < 0 || c === last || !box) return;
    const first = last === -2;
    last = c;
    if (Date.now() < paused) return;
    void tick().then(() => follow(!first));
  });
</script>

{#if lyrics.load.kind === 'loading'}
  <div class="s-lyrics s-wait" aria-busy="true">{#each [70, 55, 80, 40] as w (w)}<span class="s-sk s-c" style:width="{w}%"></span>{/each}</div>
{:else if lyrics.load.kind === 'ready'}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="s-lyrics" class:s-plain={!lyrics.synced} bind:this={box} onwheel={hold} ontouchstart={hold} ontouchmove={hold} onkeydown={(e) => (KEYS.has(e.key) || (e.key === ' ' && e.target === box)) && hold()} role="region" aria-label={t('Songtext')} tabindex="0">
    <div class="s-lines" bind:this={lines}>
      {#each lyrics.lines as line, i (i)}
        {#if lyrics.synced && line.text}
          <button type="button" class:s-now={i === lyrics.current} aria-current={i === lyrics.current ? 'true' : undefined} onclick={() => ((paused = 0), music.seek(line.startMs ?? 0))}>{line.text}</button>
        {:else}<p aria-current={i === lyrics.current ? 'true' : undefined}>{line.text}</p>{/if}
      {/each}
    </div>
  </div>
{:else}
  <div class="s-none">
    {#if lyrics.load.kind === 'empty'}<b>{t('Kein Songtext')}</b>
    {:else}
      <b>{lyrics.load.kind === 'offline' ? t('Server antwortet nicht') : t('Der Songtext ließ sich nicht laden')}</b>
      <button type="button" class="s-again" onclick={() => id && void lyrics.ask(id)}>{t('Nochmal versuchen')}</button>
    {/if}
  </div>
{/if}
