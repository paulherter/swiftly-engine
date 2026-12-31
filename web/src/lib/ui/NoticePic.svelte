<script lang="ts">
  // The picture of a notice: the cover of the library, else the one of the request, else the sign of its kind. Music is square, an artist round.
  import { engineUrl } from '../api/core';
  import { imageUrl, posterUrl } from '../api/client';
  import type { Notice } from '../api/notices';
  import { noticeSign } from '../notices';
  import Sign from '../parts/Sign.svelte';

  let { n }: { n: Notice } = $props();
  const a = $derived(n.about);
  const shape = $derived(a?.kind === 'artist' ? 'round' : a?.kind === 'album' || a?.kind === 'track' || n.event.startsWith('music_') || n.event === 'new_album' ? 'square' : '');
  const id = $derived(a?.itemId ?? n.itemId);
  let failed = $state<string[]>([]);
  let poster = $state('');
  let shown = $state('');
  const own = $derived(id ? imageUrl(id, 'primary', 96, a?.imageTag ?? undefined) : '');
  const ownGone = $derived(!own || failed.includes(own));
  $effect(() => {
    const path = ownGone ? a?.poster : null;
    let alive = true;
    poster = '';
    if (path) void posterUrl(path).then((u) => alive && (poster = u ?? ''));
    return () => (alive = false);
  });
  const src = $derived([own, a?.pictureUrl ? engineUrl(a.pictureUrl) : '', poster].find((u) => u && !failed.includes(u)) ?? '');
</script>

<span class="s-pic s-c {shape}">
  {#if src}<img class:loaded={shown === src} {src} alt="" decoding="async" onload={() => (shown = src)} onerror={() => (failed = [...failed, src])} />{:else}<Sign n={noticeSign(n)} s={22} />{/if}
</span>

<style>
  .s-pic {
    --r: var(--r-s);
    --icon: var(--p-16);

    position: relative;
    display: grid;
    flex: none;
    place-items: center;
    width: var(--p-36);
    height: var(--p-54);
    overflow: hidden;
    background: var(--color-surface-raised);
    color: var(--color-text-tertiary);
  }

  .square,
  .round {
    height: var(--p-36);
  }

  .round {
    border-radius: 50%;
    corner-shape: round;
  }

  img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
</style>
