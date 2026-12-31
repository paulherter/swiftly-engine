<script lang="ts">
  import type { OutArtist, RequestRef, TopArtist } from '../../api/music';
  import { t } from '../../i18n';
  import { engineUrl } from '../../api/client';
  import { askedWord } from '../../music-asked';
  import { outArtist } from '../../outside-music';
  import MusicTile from './MusicTile.svelte';

  // An artist of the charts or of the outside catalogue: round like every artist tile. A tap opens the page of the artist and never asks for anything.
  let { artist, asked }: { artist: TopArtist | OutArtist; asked?: RequestRef | null } = $props();
  const sub = $derived(artist.inLibrary ? t('In deiner Musik') : asked ? askedWord(asked).text : 'disambiguation' in artist ? (artist.disambiguation ?? '') : '');
  // Whoever is only looked up has a picture on demand as well; without one the sign for a person stays.
  const picture = $derived('listenCount' in artist ? artist.pictureUrl : `/swiftly/v1/music/artist-picture/${artist.mbid}`);
  const cover = $derived('cover' in artist ? artist.cover : undefined);
</script>

<MusicTile {cover} url={picture ? engineUrl(picture) : undefined} name={artist.name} {sub} round href={outArtist({ mbid: artist.mbid, name: artist.name, url: picture })} />
