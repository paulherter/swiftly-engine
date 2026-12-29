<script lang="ts">
  import { fade } from 'svelte/transition';
  import { resolve } from '$app/paths';
  import { t } from '../../i18n';
  import { trackArtist } from '../../music-rules';
  import Sign from '../../parts/Sign.svelte';
  import { lyrics } from '../../state/lyrics.svelte';
  import { music } from '../../state/music-player.svelte';
  import Cover from './Cover.svelte';
  import LyricsPanel from './LyricsPanel.svelte';
  import Plus from './Plus.svelte';
  import QueuePanel from './QueuePanel.svelte';
  import { people } from './song-menu';

  // The column at the right edge (app: WideSideColumn.swift): the song, its lyrics or the queue, as the two signs in the player say.
  // A narrow window lays it over the page (`up`).
  lyrics.follow();
  const tr = $derived(music.now);
  const side = $derived(music.side);
  // The card looks into the lyrics: four lines from the one sung now.
  const from = $derived(Math.max(0, Math.min(Math.max(lyrics.current, 0), lyrics.lines.length - 4)));
  let box: HTMLElement | undefined = $state();
  $effect(() => {
    void tr?.id;
    box?.querySelector('.s-song')?.scrollTo({ top: 0 });
  });
  $effect(() => {
    if (!music.panel) return;
    const key = (e: KeyboardEvent) => e.key === 'Escape' && !document.querySelector('dialog[open], .s-menu') && (music.panel = false);
    addEventListener('keydown', key);
    return () => removeEventListener('keydown', key);
  });
</script>

{#snippet words(now: NonNullable<typeof tr>)}
  <span class="s-words">
    <b>{#if now.album}<a href={resolve('/music/album/[id]', { id: now.album.id })}>{now.title}</a>{:else}{now.title}{/if}</b>
    <span>{#each people(now) as a, n (a.id)}{n ? ', ' : ''}<a href={resolve('/music/artist/[id]', { id: a.id })}>{a.name}</a>{:else}{trackArtist(now)}{/each}</span>
  </span>
  <Plus track={now} disc />
{/snippet}

{#if tr}
  {#if music.panel}<button type="button" class="s-scrim" tabindex="-1" aria-hidden="true" onclick={() => (music.panel = false)} transition:fade={{ duration: 150 }}></button>{/if}
  <aside class="s-side s-page s-c" class:s-up={music.panel} bind:this={box} aria-label={t('Läuft gerade')}>
    {#if side === 'song'}
      <div class="s-pane s-song" in:fade={{ duration: 150 }}>
        <span class="s-art s-c"><Cover cover={tr.cover} name={tr.title} width={640} eager /></span>
        <div class="s-head">{@render words(tr)}</div>
        {#if lyrics.load.kind === 'ready'}
          <button type="button" class="s-card s-lcard s-c" aria-label={t('Songtext')} onclick={() => music.showSide('lyrics')}>
            <span>{t('Songtext')}<Sign n="right" s={12} /></span>
            {#each lyrics.lines.slice(from, from + 4) as line, i (from + i)}<b class:s-now={!lyrics.synced || from + i === lyrics.current}>{line.text || '♪'}</b>{/each}
          </button>
        {/if}
        {#if tr.album || people(tr).length}
          <h3>{t('Über den Song')}</h3>
          {#if tr.album}
            <a class="s-way s-c" href={resolve('/music/album/[id]', { id: tr.album.id })}><span class="s-art s-c"><Cover cover={tr.cover} width={96} /></span><span class="s-words"><b>{tr.album.name}</b><span>{t('Album')}</span></span><Sign n="right" s={12} /></a>
          {/if}
          {#each people(tr) as a (a.id)}
            <a class="s-way s-c" href={resolve('/music/artist/[id]', { id: a.id })}><span class="s-art s-rnd"><Cover person /></span><span class="s-words"><b>{a.name}</b><span>{t('Künstler')}</span></span><Sign n="right" s={12} /></a>
          {/each}
        {/if}
      </div>
    {:else}
      <div class="s-pane" in:fade={{ duration: 150 }}>
        <div class="s-head s-small"><span class="s-art s-c"><Cover cover={tr.cover} name={tr.title} width={160} /></span>{@render words(tr)}</div>
        <div class="s-body">{#if side === 'lyrics'}<LyricsPanel />{:else}<div class="s-qbox"><QueuePanel /></div>{/if}</div>
      </div>
    {/if}
  </aside>
{/if}
