<script lang="ts">
  import type { MusicRequest, TopArtist } from '../../api/music';
  import { stateLabel } from '../../requests';
  import { t } from '../../i18n';
  import { engineUrl } from '../../api/client';
  import MusicTile from './MusicTile.svelte';

  // A chart artist: round like every artist tile. In the library or already asked for, the sub line says so and the tile stops being a button; otherwise a tap asks for the artist (Swiftly Wish for music).
  let { artist, asked, canAsk, onask }: { artist: TopArtist; asked?: MusicRequest; canAsk: boolean; onask: () => void } = $props();
  const done = $derived(artist.inLibrary || !!asked);
  const sub = $derived(artist.inLibrary ? t('In deiner Musik') : asked ? stateLabel(asked).text : '');
</script>

<MusicTile cover={artist.cover} url={artist.pictureUrl ? engineUrl(artist.pictureUrl) : undefined} name={artist.name} {sub} round disabled={done || !canAsk} label={done ? artist.name : t('Anfragen: {title}', { title: artist.name })} onclick={onask} />
