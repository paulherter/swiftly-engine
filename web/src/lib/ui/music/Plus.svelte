<script lang="ts" module>
  import { mount, unmount } from 'svelte';
  import AddToPlaylist from '../AddToPlaylist.svelte';
  import { stage } from '../../parts/stage';
  import { libraryChanged } from '../../state/music-library.svelte';

  /** Opens "In eine Playlist" for these songs from anywhere. */
  export function addToPlaylist(itemIds: string[]) {
    const sheet = mount(AddToPlaylist, { target: stage(), props: { itemIds, music: true, close: () => (void unmount(sheet), libraryChanged()) } });
  }
</script>

<script lang="ts">
  import Sign from '../../parts/Sign.svelte';
  import type { TrackRow } from '../../api/music';
  import { likes } from '../../state/likes.svelte';
  import { t } from '../../i18n';

  // The plus of a song (app: MusicPlusButton): puts it into the liked songs; the tick then leads to the playlists.
  let { track, disc = false, class: cls = '' }: { track: TrackRow; /** in the player: the tick stands in a disc */ disc?: boolean; class?: string } = $props();
  const on = $derived(likes.has(track));
</script>

<button type="button" class="s-plus {cls}" class:s-on={on} class:s-ticked={disc} aria-label={on ? t('Zu Playlist hinzufügen') : t('Zu Lieblingssongs hinzufügen')} onclick={(e) => (e.stopPropagation(), on ? addToPlaylist([track.id]) : void likes.set(track, true))}>
  <Sign n="plus" /><Sign n={disc ? 'check' : 'tick'} />
</button>
