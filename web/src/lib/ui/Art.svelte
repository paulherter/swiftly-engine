<script lang="ts">
  import { imageUrl, type ImageKind } from '../api/client';
  import Sign from '../parts/Sign.svelte';

  // A picture from the engine. Without one, a tile shows the sign of its kind (film or tv, 22 pt, centred);
  // a mosaic cell has no sign and keeps the title.
  let { id, kind, width, rev, label = '', symbol, alt = '', eager = false, priority = false, fallback, color, has = true }: { id: string; kind: ImageKind; width: number; rev?: number; label?: string; /** sign shown when the item has no picture */ symbol?: 'film' | 'tv' | 'people'; alt?: string; eager?: boolean; /** the main picture of the page: fetched before everything else */ priority?: boolean; /** another picture to try when this one is missing (the Player falls back to the poster) */ fallback?: ImageKind; /** dominant colour `#rrggbb` of the picture: shown behind it while it loads */ color?: string; /** false = the API says the item has no such picture: the placeholder shows and no request is made */ has?: boolean } = $props();
  let failed = $state('');
  let useFallback = $state('');
  let shown = $state('');
  const first = $derived(imageUrl(id, kind, width, rev));
  const src = $derived(fallback && useFallback === first ? imageUrl(id, fallback, width, rev) : first);
  // Fades in once decoded; a picture that is already cached is shown at once.
  const seen = (node: HTMLImageElement, url: string) => {
    if (node.complete && node.naturalWidth > 0) shown = url;
    return { update: (u: string) => node.complete && node.naturalWidth > 0 && (shown = u) };
  };
</script>

{#if has && failed !== src}
  <img use:seen={src} style:background-color={shown === src ? undefined : color} class:loaded={shown === src} {src} {alt} loading={eager ? 'eager' : 'lazy'} fetchpriority={priority ? 'high' : undefined} decoding="async" onload={() => (shown = src)} onerror={() => (fallback && src === first ? (useFallback = first) : (failed = src))} />
{:else if symbol}
  <span class="none"><Sign n={symbol} s={22} /></span>
{:else if label}
  <span class="name">{label}</span>
{/if}
