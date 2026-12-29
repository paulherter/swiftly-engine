<script lang="ts">
  import { tick } from 'svelte';
  import { t } from '../../i18n';
  import { calm } from '../../parts/motion';
  import { lyrics } from '../../state/lyrics.svelte';
  import { music } from '../../state/music-player.svelte';

  // The lyrics of the running song. With times the line sung now is white and the list follows it (a press on a line jumps there);
  // a wheel or a finger on the list stops the following for a few seconds.
  lyrics.follow();
  const id = $derived(music.now?.id);
  let box = $state<HTMLElement>();
  let paused = 0;
  const hold = () => (paused = Date.now() + 3500);

  function follow(smooth: boolean) {
    const el = box?.querySelector<HTMLElement>('[aria-current="true"]');
    if (!box || !el) return;
    const top = el.offsetTop - (box.clientHeight - el.offsetHeight) / 3;
    box.scrollTo({ top: Math.max(0, top), behavior: smooth && !calm() ? 'smooth' : 'auto' });
  }
  let last = -2;
  $effect(() => {
    void id;
    last = -2;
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
  <div class="s-lyrics" class:s-plain={!lyrics.synced} bind:this={box} onwheel={hold} ontouchstart={hold} ontouchmove={hold} role="region" aria-label={t('Songtext')} tabindex="0">
    {#each lyrics.lines as line, i (i)}
      {#if lyrics.synced && line.text}
        <button type="button" class:s-now={i === lyrics.current} aria-current={i === lyrics.current ? 'true' : undefined} onclick={() => ((paused = 0), music.seek(line.startMs ?? 0))}>{line.text}</button>
      {:else}<p aria-current={i === lyrics.current ? 'true' : undefined}>{line.text}</p>{/if}
    {/each}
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
