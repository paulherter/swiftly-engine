<script lang="ts">
  import { engineUrl } from '../../api/client';
  import type { NewRelease, OutAlbum, RequestRef } from '../../api/music';
  import { releaseDate, releaseType } from '../../music-rules';
  import { lang, t } from '../../i18n';
  import { askedMark } from '../../music-asked';
  import { outAlbum } from '../../outside-music';
  import AskBadge from '../AskBadge.svelte';
  import MusicTile from './MusicTile.svelte';

  // An album of the outside catalogue: a new one of an artist in the library, or one on the page of an artist. A tap opens its page and
  // never asks for anything.
  let { release: r, asked, named = false }: { release: NewRelease | OutAlbum; asked?: RequestRef | null; /** say who it is by */ named?: boolean } = $props();
  const fresh = $derived('releasedOn' in r);
  const when = $derived('releasedOn' in r ? releaseDate(r.releasedOn, lang) : r.year);
  const here = $derived('inLibrary' in r && r.inLibrary);
  const mark = $derived(asked ? askedMark(asked) : null);
  const by = $derived((fresh || named) && r.artist ? [{ mbid: r.artistMbid, name: r.artist }] : undefined);
  const sub = $derived([here ? t('In deiner Musik') : releaseType(r.primaryType), when].filter(Boolean).join(' · '));
</script>

{#snippet badge()}{#if !here}<AskBadge {mark} />{/if}{/snippet}

<MusicTile {badge} label={[r.title, mark?.text].filter(Boolean).join(', ')} url={engineUrl(r.coverUrl)} name={r.title} {sub} {by} href={outAlbum({ mbid: r.mbid, name: r.title, artist: r.artist, artistMbid: r.artistMbid, type: r.primaryType, url: r.coverUrl })} />
