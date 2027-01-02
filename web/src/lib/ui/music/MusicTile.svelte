<script lang="ts">
  import type { Snippet } from 'svelte';
  import { resolve } from '$app/paths';
  import type { AlbumCard, ArtistCard, MusicCover, PlaylistCard } from '../../api/music';
  import { t } from '../../i18n';
  import { songCount } from '../../music-library-rules';
  import Sign from '../../parts/Sign.svelte';
  import { music } from '../../state/music-player.svelte';
  import Names from './Names.svelte';
  import { albumTracks, artistTracks, fetchAndPlay, playlistTracks } from './actions';
  import Cover from './Cover.svelte';
  import Heart from './Heart.svelte';

  // The tile of music: the square cover (round for an artist), two lines. Under the pointer the cover darkens a little and the play mark
  // comes; nothing gets larger. An album, an artist or a playlist brings its own way and its songs; anything else says them itself.
  type Props = { album?: AlbumCard; artist?: ArtistCard; playlist?: PlaylistCard; href?: string; onclick?: () => void; onplay?: () => void; /** what `onplay` starts, as the player names it */ of?: string; cover?: MusicCover | null; url?: string; name?: string; sub?: string; /** who it is by, each a way of its own; `sub` follows */ by?: { id?: string; mbid?: string; name: string }[]; round?: boolean; heart?: boolean; disabled?: boolean; label?: string; badge?: Snippet };
  let { album, artist, playlist, href, onclick, onplay, of = '', cover, url, name, sub, by, round = false, heart = false, disabled = false, label, badge }: Props = $props();
  const source = $derived(album ? `album:${album.id}` : artist ? `artist:${artist.id}` : playlist ? `playlist:${playlist.id}` : '');
  const playing = $derived(source || of);
  const to = $derived(href ?? (album ? resolve('/music/album/[id]', { id: album.id }) : artist ? resolve('/music/artist/[id]', { id: artist.id }) : playlist ? resolve('/music/playlist/[id]', { id: playlist.id }) : undefined));
  const title = $derived(name ?? album?.title ?? artist?.name ?? playlist?.name ?? '');
  const line = $derived(sub ?? album?.artist?.name ?? (playlist ? songCount(playlist.trackCount) : ''));
  const who = $derived(by ?? (sub === undefined && album?.artist ? [album.artist] : []));
  const mine = $derived(!!playing && (music.source === playing || (!music.source && !!album && music.now?.album?.id === album.id)));
  const busy = $derived(!!playing && music.starting(playing));
  const start = $derived(onplay ?? (album ? () => void fetchAndPlay(albumTracks(album.id), source) : artist ? () => void fetchAndPlay(artistTracks(artist.id), source) : playlist ? () => void fetchAndPlay(playlistTracks(playlist.id), source) : undefined));
</script>

{#snippet body()}
  <span class="s-art s-c" class:s-rnd={round || !!artist}>{#if heart}<Heart />{:else}<Cover cover={cover ?? album?.cover ?? artist?.cover ?? playlist?.cover} {url} name={title} person={round || !!artist} />{/if}{@render badge?.()}</span>
  <b class:s-now={mine}>{title}</b>{#if line && !who.length}<span class="s-line">{line}</span>{/if}
{/snippet}

<div class="s-tile" class:s-mid={round || !!artist}>
  <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
  {#if to}<a href={to} aria-label={label}>{@render body()}</a>
  {:else}<button type="button" {disabled} aria-label={label} {onclick}>{@render body()}</button>{/if}
  {#if who.length}<span class="s-line"><Names people={who} />{sub ? ` · ${sub}` : ''}</span>{/if}
  {#if start}<button type="button" class="s-start" tabindex="-1" aria-label={mine && music.playing ? t('Pause') : t('{title} abspielen', { title })} aria-busy={busy || undefined} onclick={() => (busy ? undefined : mine ? void music.toggle() : start())}>{#if busy}<i class="s-spin s-dark" aria-hidden="true"></i>{:else}<Sign n={mine && music.playing ? 'pause' : 'play'} s={18} />{/if}</button>{/if}
</div>
