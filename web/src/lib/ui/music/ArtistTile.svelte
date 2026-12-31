<script lang="ts">
  import type { NearArtist, OutArtist, RequestRef, TopArtist } from '../../api/music';
  import { t } from '../../i18n';
  import { engineUrl } from '../../api/client';
  import { askedWord } from '../../music-asked';
  import { outArtist, personHref } from '../../outside-music';
  import MusicTile from './MusicTile.svelte';

  // An artist of the charts or of the outside catalogue: round like every artist tile. A tap opens the page of the artist and never asks for anything.
  let { artist, asked }: { artist: TopArtist | OutArtist | NearArtist; asked?: RequestRef | null } = $props();
  // Whoever is close to an artist of the person says to whom.
  const near = $derived('because' in artist ? artist.because : undefined);
  const here = $derived('libraryArtistId' in artist ? artist.libraryArtistId : undefined);
  const sub = $derived(near ? t('Wie {name}', { name: near.name }) : artist.inLibrary ? t('In deiner Musik') : asked ? askedWord(asked).text : 'disambiguation' in artist ? (artist.disambiguation ?? '') : '');
  // Whoever is only looked up has a picture on demand as well; without one the sign for a person stays.
  const picture = $derived('pictureUrl' in artist || 'cover' in artist ? artist.pictureUrl : `/swiftly/v1/music/artist-picture/${artist.mbid}`);
  const cover = $derived('cover' in artist ? artist.cover : undefined);
</script>

<MusicTile {cover} url={picture ? engineUrl(picture) : undefined} name={artist.name} {sub} round href={here ? personHref({ id: here, name: artist.name }) : outArtist({ mbid: artist.mbid, name: artist.name, url: picture })} />
