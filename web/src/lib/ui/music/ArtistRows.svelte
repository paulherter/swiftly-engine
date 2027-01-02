<script lang="ts">
  import { untrack } from 'svelte';
  import { resolve } from '$app/paths';
  import { engineUrl, v1 } from '../../api/client';
  import type { AlbumCard, ArtistCard, NearArtist, OutRow, OutSong, TrackRow } from '../../api/music';
  import { lang, t } from '../../i18n';
  import { releaseDate, releaseType } from '../../music-rules';
  import { newest, outAlbum, releases, type Release } from '../../outside-music';
  import { askedWord } from '../../music-asked';
  import { popularRow } from '../../pages';
  import { musicFlag } from '../../state/music.svelte';
  import type { OutArtist } from '../../state/out-artist.svelte';
  import { hearing } from '../../state/song-asks.svelte';
  import { calm, motion } from '../../parts/motion';
  import { askRow, keptRow } from '../../state/out-row';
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
  /** So long the place of the songs is kept; then it closes, and what comes later is there on the next visit. */
  const KEPT_MS = 12_000;
  /** What stands below moves up in its own time, and only for the artist it was meant for. */
  async function close(of: string) {
    if (quiet || songs?.items.length) return;
    const from = { height: `${list?.offsetHeight ?? 0}px`, opacity: 1, overflow: 'hidden' };
    if (!calm()) await list?.animate([from, { ...from, height: '0px', opacity: 0 }], motion('leave')).finished.catch(() => undefined);
    if (of === mbid && !songs?.items.length) quiet = true;
  }
  let list = $state<HTMLElement>();
  /** What came while a finger or a pointer was on the songs: the row somebody is about to press stays where it is until they are gone. */
  let later: OutRow<OutSong> | undefined;
  const swap = () => {
    if (later) songs = later;
    later = undefined;
  };
  $effect(() => {
    if (!asks) return;
    const m = mbid;
    songs = keptRow(`songs:${m}`);
    near = keptRow(`near:${m}`);
    quiet = false;
    later = undefined;
    const end = setTimeout(() => void close(m), KEPT_MS);
    const stop = untrack(() => [
      () => clearTimeout(end),
      askRow<OutSong>(...popularRow(m), (r, done) => {
        if (done && !r.items.length) void close(m);
        if (!r.items.length || quiet) return;
        later = r;
        if (!((top.length || songs?.items.length) && list?.matches(':hover, :focus-within'))) swap();
      }, () => hearing(() => v1.outPopular(m, false)), 8),
      askRow<NearArtist>(`near:${m}`, () => v1.outSimilar(m), (r, done) => done && (near = r))
    ]);
    return () => stop.forEach((s) => s());
  });
  const heard = $derived(asks && songs?.items.length ? songs.items : undefined);
  let more = $state(false);
  /** Where songs had to be waited for, the line under them keeps its place from the start, and stays when there is nothing more to show. */
  let held = $state(false);
  $effect.pre(() => {
    void mbid;
    held = asks && untrack(() => !keptRow<OutSong>(`songs:${mbid}`)?.items.length);
  });
  const all = $derived(releases(albums, asks ? out.albums : []));
  const now = $derived(new Date().toISOString().slice(0, 10));
  const fresh = $derived(newest(all, now));
  const alikeOut = $derived(asks ? near?.items.length ? near.items : [] : []);
  // Until the answer from outside is whole, a kind that has nothing yet keeps its place.
  const comes = $derived(asks && (out.view.kind === 'loading' || out.filling));
  const KINDS: Release['kind'][] = ['album', 'single', 'ep', 'live'];
  /** A kind that comes later stands below those that are there, and what is still awaited comes last: no row on the page moves for it. */
  let stood: { of: string; kinds: Release['kind'][] } = { of: '', kinds: [] };
  const kinds = $derived.by(() => {
    const has = KINDS.filter((k) => all.some((r) => r.kind === k));
    const was = stood.of === mbid + id ? stood.kinds.filter((k) => has.includes(k)) : [];
    stood = { of: mbid + id, kinds: [...was, ...has.filter((k) => !was.includes(k))] };
    return [...stood.kinds, ...KINDS.filter((k) => !has.includes(k))];
  });
  const titles = { album: t('Alben'), single: t('Singles'), ep: t('EPs'), live: t('Live & Sammlungen') };
  const word = (r: Release) => [releaseType(r.type), r.when && releaseDate(r.when, lang), r.here ? '' : r.out && out.asked(r.out) ? askedWord(out.asked(r.out)!).text : ''].filter(Boolean).join(' · ');
  const way = (r: Release) => (r.here ? resolve('/music/album/[id]', { id: r.here.id }) : outAlbum({ mbid: r.out!.mbid, name: r.title, artist: r.out!.artist, artistMbid: r.out!.artistMbid, type: r.out!.primaryType, url: r.out!.coverUrl }));
</script>

{#snippet rail(title: string, kind: Release['kind'])}
  {@const some = all.filter((r) => r.kind === kind)}
  {#if some.length}<Rail {title} shape="cover">{#each some as r (r.key)}{#if r.here}<MusicTile album={r.here} sub={[releaseType(r.type), r.when.slice(0, 4)].filter(Boolean).join(' · ')} />{:else}<ReleaseTile release={r.out!} asked={out.asked(r.out!)} />{/if}{/each}</Rail>
  {:else if comes}<section class="rail" aria-hidden="true"><div class="rail-head"><h2><span class="s-sk s-c bone">&nbsp;</span></h2></div><div class="track cover">{#each Array(8) as _, i (i)}<div class="s-tile"><div><span class="s-art s-c s-sk"></span><b><span class="s-sk s-c bone">&nbsp;</span></b><span class="s-line"><span class="s-sk s-c bone">&nbsp;</span></span></div></div>{/each}</div></section>{/if}
{/snippet}

{#if heard || top.length || (asks && !quiet)}
  <section bind:this={list} onpointerleave={swap} onfocusout={swap}>
    <div class="rail-head"><h2>{t('Top-Songs')}</h2>{#if id && (top.length || albums.length)}<div class="more"><a class="all" href="{resolve('/music/songs')}?artist={id}" aria-label="{t('Top-Songs')}, {t('Alle')}">{t('Alle')} ›</a></div>{/if}</div>
    {#if heard}
      <Songs mixed={heard.slice(0, more ? 10 : 5)} here={id || mbid} {source} />
      {#if heard.length > 5}<button type="button" class="more-songs s-press" aria-expanded={more} onclick={() => (more = !more)}>{more ? t('Weniger anzeigen') : t('Mehr anzeigen')}</button>{/if}
    {:else if top.length}<Songs tracks={top.slice(0, 5)} here={id} {source} />
    {:else}<div class="s-songs" aria-hidden="true">{#each Array(5) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}</div>{/if}
    {#if held && !(heard && heard.length > 5)}<div class="more-songs" aria-hidden="true"></div>{/if}
  </section>
{/if}
{#if fresh}
  <section class="fresh">
    <div class="rail-head"><h2>{t('Neueste Veröffentlichung')}</h2></div>
    <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
    <a class="s-way s-c" href={way(fresh)}><span class="s-art s-c"><Cover cover={fresh.here?.cover} url={!fresh.here && fresh.out ? engineUrl(fresh.out.coverUrl) : undefined} name={fresh.title} width={160} />{#if !fresh.here && !out.asked(fresh.out!)}<AskBadge mark={null} />{/if}</span><span class="s-words"><b>{fresh.title}</b><span>{word(fresh)}</span></span></a>
  </section>
{:else if comes}
  <section class="fresh" aria-hidden="true">
    <div class="rail-head"><h2><span class="s-sk s-c bone">&nbsp;</span></h2></div>
    <div class="s-way s-c"><span class="s-art s-c s-sk"></span><span class="s-words"><b><span class="s-sk s-c bone">&nbsp;</span></b><span><span class="s-sk s-c bone">&nbsp;</span></span></span></div>
  </section>
{/if}
{#each kinds as k (k)}{@render rail(titles[k], k)}{/each}
{#if asks && out.partial && !out.filling && out.albums.length}<p class="wquiet">{t('Gerade sind nur die bekanntesten Alben zu sehen.')}</p>{/if}
{#if comes}<!-- below what is still awaited -->{:else if alikeOut.length}<Rail title={t('Ähnliche Künstler')} shape="cover">{#each alikeOut as a (a.mbid)}<ArtistTile artist={a} />{/each}</Rail>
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

  /* as high as the line it stands for */
  .bone {
    display: inline-block;
    width: var(--p-88);
  }

  .more-songs {
    display: block;
    min-height: var(--p-44);
    padding: 0 var(--p-6);
    font-size: var(--p-13);
    color: var(--color-text-secondary);
  }
</style>
