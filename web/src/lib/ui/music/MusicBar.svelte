<script lang="ts">
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { cast } from '../../cast/session.svelte';
  import { t } from '../../i18n';
  import * as Q from '../../music-queue';
  import { trackArtist } from '../../music-rules';
  import { openMenu } from '../../parts/menu';
  import type { MenuRow } from '../../parts/Menu.svelte';
  import Sign from '../../parts/Sign.svelte';
  import Slide from '../../parts/Slide.svelte';
  import { music, type Side } from '../../state/music-player.svelte';
  import Column from './Column.svelte';
  import Cover from './Cover.svelte';
  import MusicCast from './MusicCast.svelte';
  import NowPlaying from './NowPlaying.svelte';
  import Plus from './Plus.svelte';
  import { people, songMenu } from './song-menu';
  import Time from './Time.svelte';
  import Transport from './Transport.svelte';

  // The player of the music half (app: WidePlayerBar.swift): a glass bar under the whole window, on a phone a capsule over the tab bar
  // that opens the full player. What a narrow window has no room for stands in "…".
  let { column = true }: { /** the music half: the column stands on the right. An audiobook has none */ column?: boolean } = $props();
  const tr = $derived(music.now);
  const failed = $derived(music.status === 'error' && !!music.problem);
  const level = $derived(music.muted ? 0 : music.volume);
  let w = $state(innerWidth);
  const phone = $derived(w < 760);
  const over = $derived(w < 1040);
  const lit = (which: Side) => music.side === which && (!over || music.panel);
  const casts = $derived(music.castOn && cast.state.kind === 'casting' ? cast.state.device : '');
  $effect(() => {
    if (!over) music.panel = false;
  });

  function open() {
    if (phone) music.open = true;
    else if (music.book) void goto(resolve('/books/[id]', { id: music.book.id }));
    else if (tr?.album) void goto(resolve('/music/album/[id]', { id: tr.album.id }));
  }
  function more(b: HTMLElement) {
    const q = music.queue;
    const rows: MenuRow[] = music.book ? [] : [
      { n: 'shuffle', label: t('Zufall'), on: q.shuffled || undefined, pick: () => music.toggleShuffle() },
      { n: q.repeat === 'one' ? 'repeat1' : 'repeat', label: q.repeat === 'one' ? t('Song wiederholen') : t('Alles wiederholen'), on: q.repeat !== 'off' || undefined, pick: () => music.cycleRepeat() },
      'line'
    ];
    openMenu(b, { title: tr?.title ?? '', rows: [...rows, { n: 'close', label: t('Player schließen'), pick: () => music.close() }] });
  }
  const speaker = $derived(level === 0 ? 'mute' : 'speaker');
</script>

<svelte:window bind:innerWidth={w} />

{#if tr}
  {#if column && !phone}<Column />{/if}
  <div class="s-mini s-song s-glass {phone ? 's-cap-m' : 's-bar-m'}" class:s-whole={column} role="region" aria-label={t('Musik-Player')}>
    {#if phone}
      <button type="button" class="s-who" onclick={open} aria-label="{tr.title}, {trackArtist(tr)}">
        <span class="s-cov"><Cover cover={tr.cover} name={tr.title} width={96} /></span>
        <span class="s-two"><b>{tr.title}</b><span class:s-warn={failed}>{failed ? music.problem : casts ? t('Läuft auf {name}', { name: casts }) : trackArtist(tr)}</span></span>
      </button>
      <button type="button" class="s-b s-go" aria-label={music.playing ? t('Pause') : t('Abspielen')} onclick={() => void music.toggle()}><Sign n={music.playing ? 'pause' : 'play'} /></button>
      <button type="button" class="s-b s-go" aria-label={t('Weiter')} disabled={!Q.nextEntry(music.queue) && !Q.repeatsCurrent(music.queue)} onclick={() => music.next()}><Sign n="next" /></button>
    {:else}
      <!-- the right click is a second way to the menu of the song -->
      <div class="s-who" role="group" aria-label={t('Läuft gerade')} oncontextmenu={(e) => !music.book && (e.preventDefault(), songMenu(e.currentTarget.querySelector<HTMLElement>('.s-cov')!, tr))}>
        <button type="button" class="s-cov s-c" tabindex="-1" aria-hidden="true" onclick={open}><Cover cover={tr.cover} name={tr.title} width={160} eager /></button>
        <span class="s-two">
          <b><button type="button" onclick={open}>{tr.title}</button></b>
          <span class:s-warn={failed}>{#if failed}{music.problem}{:else}{#each music.book ? [] : people(tr) as a, n (a.id)}{n ? ', ' : ''}<a href={resolve('/music/artist/[id]', { id: a.id })}>{a.name}</a>{:else}{trackArtist(tr)}{/each}{/if}</span>
        </span>
        {#if !music.book}<Plus track={tr} disc />{/if}
      </div>
      <div class="s-play"><Transport /><Time /></div>
      <div class="s-end">
        {#if column}
          <button type="button" class="s-b" class:s-on={lit('lyrics')} aria-pressed={lit('lyrics')} aria-label={t('Songtext')} onclick={() => music.showSide('lyrics', over)}><Sign n="vocal" /></button>
          <button type="button" class="s-b" class:s-on={lit('queue')} aria-pressed={lit('queue')} aria-label={t('Warteschlange')} onclick={() => music.showSide('queue', over)}><Sign n="queue" /></button>
        {/if}
        <MusicCast />
        <span class="s-vol">
          <button type="button" class="s-b" aria-label={level === 0 ? t('Ton an') : t('Ton aus')} onclick={() => music.toggleMute()}><Sign n={speaker} /></button>
          <span class="s-pull"><Slide label={t('Lautstärke')} value={level} level onset={(v) => music.setVolume(v)} onmove={(v) => v !== null && music.setVolume(v)} /></span>
        </span>
        {#if music.book}<button type="button" class="s-b" aria-label={t('Schließen')} onclick={() => music.close()}><Sign n="close" /></button>
        {:else}<button type="button" class="s-b s-rest" aria-label={t('Mehr')} aria-haspopup="menu" aria-expanded="false" onclick={(e) => more(e.currentTarget)}><Sign n="dots" /></button>{/if}
      </div>
    {/if}
  </div>
  {#if phone}<NowPlaying />{/if}
{/if}
