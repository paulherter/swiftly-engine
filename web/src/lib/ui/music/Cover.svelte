<script lang="ts">
  import { imageUrl } from '../../api/client';
  import type { MusicCover } from '../../api/music';
  import Sign from '../../parts/Sign.svelte';

  // The one picture of music, square, as large as its place. Until it has loaded its own colour stands there; without one the quiet
  // field with the waves, for an artist with a person. `url`: an outside address (the cover of a new release).
  type Props = { cover?: MusicCover | null; url?: string; name?: string; width?: number; person?: boolean; eager?: boolean };
  let { cover, url, name = '', width = 320, person = false, eager = false }: Props = $props();
  const src = $derived(url ?? (cover ? imageUrl(cover.itemId, 'primary', width, cover.tag) : ''));
  let failed = $state('');
  let shown = $state('');
  // A picture that is already cached is shown at once, no fade.
  const seen = (node: HTMLImageElement, u: string) => {
    if (node.complete && node.naturalWidth > 0) shown = u;
    return { update: (n: string) => node.complete && node.naturalWidth > 0 && (shown = n) };
  };
</script>

<span class="s-pic" style:background-color={cover?.color && shown !== src && failed !== src ? cover.color : undefined}>
  {#if src && failed !== src}
    <img use:seen={src} class:loaded={shown === src} {src} crossorigin={url ? 'anonymous' : undefined} alt="" loading={eager ? 'eager' : 'lazy'} decoding="async" draggable="false" onload={() => (shown = src)} onerror={() => (failed = src)} />
  {:else if person}<Sign n="person" />
  {:else}<Sign n="music" />{/if}
</span>
