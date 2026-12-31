<script lang="ts">
  import { MediaQuery } from 'svelte/reactivity';
  import { resolve } from '$app/paths';
  import { engineUrl } from '../../api/client';
  import type { OutSong, TrackRow } from '../../api/music';
  import { t } from '../../i18n';
  import { clock, playable, releaseType, trackArtist, unplayableNote } from '../../music-rules';
  import type { MenuRow } from '../../parts/Menu.svelte';
  import Sign from '../../parts/Sign.svelte';
  import { music } from '../../state/music-player.svelte';
  import Cover from './Cover.svelte';
  import Plus from './Plus.svelte';
  import { askedWord } from '../../music-asked';
  import { LongList } from '../../state/long-list.svelte';
  import { askedOf } from '../../state/song-asks.svelte';
  import { follow } from './actions';
  import Names from './Names.svelte';
  import { people, songMenu } from './song-menu';
  import SongSheet from './SongSheet.svelte';
  import Waves from './Waves.svelte';

  // The rows of songs (app: WideSongRow.swift). `album`: the number and the guests, no cover, no album. A press anywhere plays from
  // there on; the names in a row are ways of their own; "…" and the right click open the same menu.
  // `mixed`: songs of the outside catalogues. One that is here is a row like any other; one that is not opens a sheet with what brings it.
  type Props = { tracks?: TrackRow[]; mixed?: OutSong[]; kind?: 'album' | 'list'; numbered?: boolean; /** the page's own id: no way back to itself */ here?: string; /** whose album it is: only the others are named */ by?: string; /** marks the queue's source for the library */ source?: string; first?: number; extra?: (i: number) => MenuRow[]; /** what plays on after a press, when the list shows only a part (a disc) */ all?: TrackRow[]; /** the songs behind these, when the list is still growing */ rest?: () => Promise<TrackRow[]>; rowKey?: (tr: TrackRow, i: number) => string };
  let { tracks = [], mixed, kind = 'list', numbered: counts = true, here = '', by = '', source = '', first = 1, extra, all, rest, rowKey = (tr, i) => `${tr.id} ${i}` }: Props = $props();
  // A phone counts only the songs of an album, as the iPhone app does.
  const wide = new MediaQuery('min-width: 760px', true);
  const numbered = $derived(counts && (kind === 'album' || wide.current));
  const rows = $derived<{ tr?: TrackRow; out?: OutSong }[]>(mixed ? mixed.map((out) => ({ tr: out.track, out })) : tracks.map((tr) => ({ tr })));
  const long = new LongList(() => rows.length, '.s-song-row');
  let opened = $state<OutSong>();
  const now = $derived(music.now?.id);
  function play(tr: TrackRow) {
    if (tr.id === now) return void music.toggle();
    const can = (all ?? rows.flatMap((r) => r.tr ?? [])).filter(playable);
    music.playTracks(can, Math.max(0, can.indexOf(tr)), false, source);
    if (rest) follow(rest);
  }
  const guests = (tr: TrackRow) => {
    const names = tr.artists?.length ? tr.artists.map((a) => a.name) : tr.artist ? [tr.artist.name] : [];
    const others = names.filter((n, i) => n !== by && names.indexOf(n) === i);
    return others.length ? (names.includes(by) ? t('mit {names}', { names: others.join(', ') }) : others.join(', ')) : '';
  };
</script>

<ol class="s-songs" class:s-album={kind === 'album'} class:s-numbered={numbered} bind:this={long.el} style:min-height="{long.height}px" style:padding-top="{long.part.before}px" style:padding-bottom="{long.part.after}px" onfocusin={long.onfocus} onfocusout={long.onfocus}>
  {#each long.places as i (i === null ? '' : rows[i].tr ? rowKey(rows[i].tr!, i) : `${rows[i].out!.mbid} ${i}`)}
    {@const { tr, out } = i === null ? {} : rows[i]}
    {#if i === null}<li style:height="{long.part.between}px" role="presentation"></li>
    {:else if tr}
    {@const on = tr.id === now}
    {@const no = unplayableNote(tr)}
    <!-- the right click is a second way to the menu that "…" opens -->
    <li class="s-song-row s-c" aria-setsize={rows.length} aria-posinset={i + 1} class:s-now={on} class:s-cannot={!!no} oncontextmenu={(e) => (e.preventDefault(), songMenu(e.currentTarget.querySelector<HTMLElement>('.s-dots')!, tr, { here, more: extra?.(i) }))}>
      <button type="button" class="s-hit" disabled={!!no} aria-label={on && music.playing ? t('Pause') : t('{title} abspielen', { title: tr.title })} aria-current={on ? 'true' : undefined} onclick={() => play(tr)}></button>
      {#if numbered}
        <span class="s-no">{#if on}<Waves />{:else}<span>{kind === 'album' ? tr.trackNumber || '' : first + i}</span>{/if}<Sign n={on && music.playing ? 'pause' : 'play'} s={16} /></span>
      {/if}
      {#if kind === 'list'}<span class="s-art s-c"><Cover cover={tr.cover} name={tr.title} width={96} />{#if !numbered}<Sign n={on && music.playing ? 'pause' : 'play'} s={16} />{/if}</span>{/if}
      <span class="s-words">
        <b>{tr.title}</b>
        {#if no}<span class="s-why">{no}</span>
        {:else if kind === 'album'}{#if guests(tr)}<span>{guests(tr)}</span>{/if}
        {:else}<span class="s-by">{#each people(tr) as a, n (a.id)}{n ? ', ' : ''}{#if a.id === here}{a.name}{:else}<a href={resolve('/music/artist/[id]', { id: a.id })}>{a.name}</a>{/if}{:else}{trackArtist(tr)}{/each}</span>{/if}
      </span>
      {#if kind === 'list'}<span class="s-from">{#if tr.album}<a href={resolve('/music/album/[id]', { id: tr.album.id })}>{tr.album.name}</a>{/if}</span>{/if}
      {#if on && !numbered}<Waves />{/if}
      <Plus track={tr} />
      <span class="s-len">{clock(tr.durationMs)}</span>
      <button type="button" class="s-dots" aria-label={t('Mehr zu {title}', { title: tr.title })} aria-haspopup="menu" aria-expanded="false" onclick={(e) => songMenu(e.currentTarget, tr, { here, more: extra?.(i) })}><Sign n="dots" s={24} /></button>
    </li>
    {:else if out}
    {@const ref = askedOf(out)}
    {@const type = out.ask?.kind === 'album' ? releaseType(out.ask.type) : ''}
    <li class="s-song-row s-c s-away" aria-setsize={rows.length} aria-posinset={i + 1}>
      <button type="button" class="s-hit" aria-haspopup="dialog" aria-label={t('{title}, nicht auf deinem Server', { title: out.title })} onclick={() => (opened = out)}></button>
      {#if numbered}<span class="s-no"><span>{first + i}</span></span>{/if}
      <span class="s-art s-c"><Cover url={out.coverUrl ? engineUrl(out.coverUrl) : undefined} name={out.title} width={96} /></span>
      <span class="s-words"><b>{out.title}</b><span class="s-by">{#if ref}{askedWord(ref).text}{' · '}{/if}<Names people={out.artists} {here} /></span></span>
      <span class="s-from">{[type, out.ask?.title].filter(Boolean).join(' · ')}</span>
      <span class="s-len">{clock(out.durationMs)}</span>
      <span class="s-dots"><Sign n="right" s={12} /></span>
    </li>
    {/if}
  {/each}
</ol>

{#if opened}<SongSheet song={opened} close={() => (opened = undefined)} />{/if}
