<script lang="ts">
  import { imageUrl, type ImageKind, type Marked } from '../api/client';
  import Sign from '../parts/Sign.svelte';
  import { nowShown, wasShown } from '../state/pictures';

  // A picture from the engine. Without one, a tile shows the sign of its kind (film or tv, 22 pt, centred);
  // a mosaic cell has no sign and keeps the title.
  let { id, kind, width, of, label = '', symbol, alt = '', eager = false, priority = false, fallback, color, has = true }: { id: string; kind: ImageKind; width: number; /** the title the picture belongs to, for its mark */ of?: Marked; label?: string; /** sign shown when the item has no picture */ symbol?: 'film' | 'tv' | 'people'; alt?: string; eager?: boolean; /** the main picture of the page: fetched before everything else */ priority?: boolean; /** another picture to try when this one is missing (the Player falls back to the poster) */ fallback?: ImageKind; /** dominant colour `#rrggbb` of the picture: shown behind it while it loads */ color?: string; /** false = the API says the item has no such picture: the placeholder shows and no request is made */ has?: boolean } = $props();
  let failed = $state('');
  let useFallback = $state('');
  let shown = $state('');
  const first = $derived(imageUrl(id, kind, width, of));
  const src: string = $derived(fallback && useFallback === first ? imageUrl(id, fallback, width, of) : first);
  const there = $derived(shown === src || wasShown(src));
  // Fades in once decoded; a picture that is already cached is shown at once.
  const seen = (node: HTMLImageElement, url: string) => {
    if (node.complete && node.naturalWidth > 0) shown = url;
    return { update: (u: string) => node.complete && node.naturalWidth > 0 && (shown = u) };
  };
</script>

{#if has && failed !== src}
  <img use:seen={src} style:background-color={there ? undefined : color} class:loaded={there} {src} {alt} loading={eager || there ? 'eager' : 'lazy'} fetchpriority={priority ? 'high' : undefined} decoding={there ? 'sync' : 'async'} onload={() => (shown = nowShown(src))} onerror={() => (fallback && src === first ? (useFallback = first) : (failed = src))} />
{:else if symbol}
  <span class="none"><Sign n={symbol} s={22} /></span>
{:else if label}
  <span class="name">{label}</span>
{/if}
