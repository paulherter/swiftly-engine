<script lang="ts">
  import { untrack } from 'svelte';
  import { resolve } from '$app/paths';
  import { engineUrl, v1 } from '../../api/client';
  import type { AlbumCard, ArtistCard, NearArtist, OutRow, OutSong, TrackRow } from '../../api/music';
  import { lang, t } from '../../i18n';
  import { releaseDate, releaseType } from '../../music-rules';
  import { newest, outAlbum, releases, type Release } from '../../outside-music';
  import { askedWord } from '../../music-asked';
  import { musicFlag } from '../../state/music.svelte';
  import type { OutArtist } from '../../state/out-artist.svelte';
  import { askRow, keptRow } from '../../state/out-row';
  import { hearing } from '../../state/song-asks.svelte';
  import AskBadge from '../AskBadge.svelte';
  import Rail from '../Rail.svelte';
  import ArtistTile from './ArtistTile.svelte';
  import Cover from './Cover.svelte';
  import MusicTile from './MusicTile.svelte';
  import ReleaseTile from './ReleaseTile.svelte';
  import Songs from './Songs.svelte';

  // The rows of an artist, the same whether they are on the server or not: the songs heard most, the newest release, then everything they
  // put out from new to old, what is here beside what is missing, and who is heard by the same people. What is here never waits for the
  // rest. `id`: their page here.
  type Props = { out: OutArtist; mbid?: string; id?: string; albums?: AlbumCard[]; top?: TrackRow[]; alike?: ArtistCard[]; source?: string };
  let { out, mbid = '', id = '', albums = [], top = [], alike = [], source = '' }: Props = $props();
  const asks = $derived(!!mbid && !!musicFlag.rights?.request);

  let songs = $state.raw<OutRow<OutSong>>();
  let near = $state.raw<OutRow<NearArtist>>();
  let quiet = $state(false);
  let list = $state<HTMLElement>();
  $effect(() => {
    if (!asks) return;
    const m = mbid;
    songs = keptRow(`songs:${m}`);
    near = keptRow(`near:${m}`);
    quiet = false;
    const stop = untrack(() => [
      askRow<OutSong>(`songs:${m}`, () => hearing(() => v1.outPopular(m)), (r, done) => {
        quiet = done && !r.items.length;
        // Never under a finger or a pointer: the row somebody is about to press stays where it is.
        if (r.items.length && !(top.length && list?.matches(':hover, :focus-within'))) songs = r;
      }),
      askRow<NearArtist>(`near:${m}`, () => v1.outSimilar(m), (r, done) => done && (near = r))
    ]);
    return () => stop.forEach((s) => s());
  });
  const heard = $derived(asks && songs?.items.length ? songs.items : undefined);
  let more = $state(false);
  const all = $derived(releases(albums, asks ? out.albums : []));
  const now = $derived(new Date().toISOString().slice(0, 10));
  const fresh = $derived(newest(all, now));
  const alikeOut = $derived(asks ? near?.items.length ? near.items : [] : []);
  const word = (r: Release) => [releaseType(r.type), r.when && releaseDate(r.when, lang), r.here ? '' : r.out && out.asked(r.out) ? askedWord(out.asked(r.out)!).text : ''].filter(Boolean).join(' · ');
  const way = (r: Release) => (r.here ? resolve('/music/album/[id]', { id: r.here.id }) : outAlbum({ mbid: r.out!.mbid, name: r.title, artist: r.out!.artist, artistMbid: r.out!.artistMbid, type: r.out!.primaryType, url: r.out!.coverUrl }));
</script>

{#snippet rail(title: string, some: Release[])}
  {#if some.length}<Rail {title} shape="cover">{#each some as r (r.key)}{#if r.here}<MusicTile album={r.here} sub={[releaseType(r.type), r.when.slice(0, 4)].filter(Boolean).join(' · ')} />{:else}<ReleaseTile release={r.out!} asked={out.asked(r.out!)} />{/if}{/each}</Rail>{/if}
{/snippet}

{#if heard || top.length || (asks && !quiet)}
  <section bind:this={list}>
    <div class="rail-head"><h2>{t('Top-Songs')}</h2>{#if id && (top.length || albums.length)}<div class="more"><a class="all" href="{resolve('/music/songs')}?artist={id}" aria-label="{t('Top-Songs')}, {t('Alle')}">{t('Alle')} ›</a></div>{/if}</div>
    {#if heard}
      <Songs mixed={heard.slice(0, more ? 10 : 5)} here={id || mbid} {source} />
      {#if heard.length > 5}<button type="button" class="more-songs s-press" aria-expanded={more} onclick={() => (more = !more)}>{more ? t('Weniger anzeigen') : t('Mehr anzeigen')}</button>{/if}
    {:else if top.length}<Songs tracks={top.slice(0, 5)} here={id} {source} />
    {:else}<div class="s-songs" aria-hidden="true">{#each Array(5) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}</div>{/if}
  </section>
{/if}
{#if fresh}
  <section class="fresh">
    <div class="rail-head"><h2>{t('Neueste Veröffentlichung')}</h2></div>
    <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
    <a class="s-way s-c" href={way(fresh)}><span class="s-art s-c"><Cover cover={fresh.here?.cover} url={!fresh.here && fresh.out ? engineUrl(fresh.out.coverUrl) : undefined} name={fresh.title} width={160} />{#if !fresh.here && !out.asked(fresh.out!)}<AskBadge mark={null} />{/if}</span><span class="s-words"><b>{fresh.title}</b><span>{word(fresh)}</span></span></a>
  </section>
{/if}
{@render rail(t('Alben'), all.filter((r) => r.kind === 'album'))}
{@render rail(t('Live & Sammlungen'), all.filter((r) => r.kind === 'live'))}
{@render rail(t('Singles & EPs'), all.filter((r) => r.kind === 'small'))}
{#if asks && out.partial && !out.filling && out.albums.length}<p class="wquiet">{t('Gerade sind nur die bekanntesten Alben zu sehen.')}</p>{/if}
{#if alikeOut.length}<Rail title={t('Ähnliche Künstler')} shape="cover">{#each alikeOut as a (a.mbid)}<ArtistTile artist={a} />{/each}</Rail>
{:else if alike.length && (!asks || near)}<Rail title={t('Ähnliche Künstler')} shape="cover">{#each alike as a (a.id)}<MusicTile artist={a} />{/each}</Rail>{/if}

<style>
  .fresh .s-way {
    max-width: var(--size-read-width);
    margin: var(--p-10) calc(-1 * var(--p-8)) 0;
  }

  /* On a phone it is a card of its own and stands in line with the rest. */
  @media (max-width: 759px) {
    .fresh .s-way {
      margin-inline: 0;
    }
  }

  .more-songs {
    min-height: var(--p-44);
    padding: 0 var(--p-6);
    font-size: var(--p-13);
    color: var(--color-text-secondary);
  }
</style>
