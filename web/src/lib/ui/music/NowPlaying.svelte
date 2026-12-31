<script lang="ts">
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { music } from '../../state/music-player.svelte';
  import { trackArtist } from '../../music-rules';
  import { t } from '../../i18n';
  import Sign from '../../parts/Sign.svelte';
  import Cover from './Cover.svelte';
  import Plus from './Plus.svelte';
  import Names from './Names.svelte';
  import { people, songMenu } from './song-menu';
  import Time from './Time.svelte';
  import Transport from './Transport.svelte';
  import MusicCast from './MusicCast.svelte';
  import QueuePanel from './QueuePanel.svelte';
  import LyricsPanel from './LyricsPanel.svelte';

  // The full player (phone): slides up over the page; lyrics and queue take the place of the cover, which then stands small beside the title above them. Closing: the arrow, Escape or a pull down on the head (follows the finger 1:1, a flick or a long pull closes).
  const tr = $derived(music.now);
  let pane = $state<'cover' | 'queue' | 'lyrics'>('cover');
  const toggle = (p: 'queue' | 'lyrics') => (pane = pane === p ? 'cover' : p);
  let dy = $state(0);
  let held: { y0: number; id: number; last: number; t: number; v: number } | null = null;

  function down(e: PointerEvent) {
    // A tap on the chevron or the queue button is theirs: no pointer capture on the head then (it would swallow the click).
    if ((e.target as HTMLElement).closest('button') || (e.pointerType === 'mouse' && e.button !== 0) || held) return;
    held = { y0: e.clientY, id: e.pointerId, last: e.clientY, t: e.timeStamp, v: 0 };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  function move(e: PointerEvent) {
    if (!held || e.pointerId !== held.id) return;
    const d = e.clientY - held.y0;
    dy = d > 0 ? d : 0;
    const dt = e.timeStamp - held.t;
    if (dt > 0) held.v = 0.7 * held.v + 0.3 * ((e.clientY - held.last) / dt);
    held.last = e.clientY;
    held.t = e.timeStamp;
  }
  function up(e: PointerEvent) {
    if (!held || e.pointerId !== held.id) return;
    const v = held.v;
    held = null;
    const far = dy > window.innerHeight * 0.25 || v > 0.6;
    dy = 0;
    if (far) music.open = false;
  }
  function album() {
    if (!tr?.album) return;
    music.open = false;
    void goto(resolve('/music/album/[id]', { id: tr.album.id }));
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && music.open && !document.querySelector('.s-menu, dialog[open]') && (music.open = false)} />

<div class="s-full-player s-page" class:s-open={music.open} style:transform={dy > 0 ? `translateY(${dy}px)` : undefined} class:s-drag={dy > 0} role="dialog" aria-modal="true" aria-label={t('Läuft gerade')} aria-hidden={!music.open} inert={!music.open}>
  {#if tr}
    {#snippet head()}
      <div class="s-head" class:s-small={pane !== 'cover'}>
        {#if pane !== 'cover'}<span class="s-art s-c"><Cover cover={tr.cover} name={tr.title} width={240} eager /></span>{/if}
        <span class="s-words">
          <b>{tr.title}</b>
          {#if music.status === 'error' && music.problem}<span class="s-warn">{music.problem}</span>{:else}<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions --><span onclick={(e) => (e.target as Element).closest('a') && (music.open = false)}>{#if !music.book && people(tr).length}<Names people={people(tr)} />{:else}<button type="button" disabled={!tr.album} onclick={album}>{trackArtist(tr)}</button>{/if}</span>{/if}
        </span>
        {#if !music.book}<Plus track={tr} disc />{/if}
      </div>
    {/snippet}
    <span class="s-behind s-art" aria-hidden="true"><Cover cover={tr.cover} width={96} eager /></span>
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="s-grab" onpointerdown={down} onpointermove={move} onpointerup={up} onpointercancel={up}>
      <button type="button" class="s-b" aria-label={t('Schließen')} onclick={() => (music.open = false)}><Sign n="down" /></button>
      {#if music.book}<span class="s-b"></span>{:else}<button type="button" class="s-b" aria-label={t('Mehr')} aria-haspopup="menu" aria-expanded="false" onclick={(e) => songMenu(e.currentTarget, tr)}><Sign n="dots" /></button>{/if}
    </div>
    {#if pane !== 'cover'}{@render head()}{/if}
    {#if pane === 'cover'}<div class="s-big"><span class="s-art s-c"><Cover cover={tr.cover} name={tr.title} width={640} eager /></span></div>
    {:else}<div class="s-body">{#if pane === 'lyrics'}<LyricsPanel />{:else}<div class="s-qbox"><QueuePanel /></div>{/if}</div>{/if}
    {#if pane === 'cover'}{@render head()}{/if}
    <Time />
    <Transport />
    <div class="s-tools">
      <button type="button" class="s-b" class:s-on={pane === 'lyrics'} aria-pressed={pane === 'lyrics'} aria-label={t('Songtext')} onclick={() => toggle('lyrics')}><Sign n="vocal" /></button>
      <MusicCast full />
      <button type="button" class="s-b" class:s-on={pane === 'queue'} aria-pressed={pane === 'queue'} aria-label={t('Warteschlange')} onclick={() => toggle('queue')}><Sign n="queue" /></button>
    </div>
  {/if}
</div>
