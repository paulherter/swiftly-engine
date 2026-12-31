<script lang="ts">
  import { resolve } from '$app/paths';
  import type { RequestStateName } from '../api/types';
  import { hold } from '../parts/hold';
  import Sign from '../parts/Sign.svelte';
  import { hueOf, kindWord, markOf, TONES } from '../requests';
  import { poster } from './poster';
  import { wordEm } from './word-em.svelte';

  // A title from outside the library: where its request stands, or a plus. Without a picture it carries its name.
  type Title = { kind: 'movie' | 'tv'; tmdbId: number; title: string; year?: number | null; poster?: string | null };
  type Props = { title: Title; /** on the server already: no sign */ here?: boolean; request?: { id?: string; state: RequestStateName; progress?: number | null; error?: string | null; is4k?: boolean } | null; menu?: (el: HTMLElement) => void };
  let { title: c, here = false, request, menu }: Props = $props();
  const st = $derived(request ? markOf(request) : null);
  const part = $derived(request?.state === 'processing' && request.progress ? Math.min(100, request.progress) / 100 : 0);
  const href = $derived(resolve('/requests/[kind]/[id]', { kind: c.kind, id: String(c.tmdbId) }) + (request?.id ? `?r=${request.id}` : ''));
</script>

<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
<a class="tile" {href} aria-label={[c.title, request?.is4k && '4K', st?.text].filter(Boolean).join(', ')} use:hold={(el) => menu?.(el)}>
  <div class="pic s-c out" use:poster={c.poster}>
    <span class="plate" style:background="linear-gradient(hsl({hueOf(c.tmdbId)} 55% 36%), hsl({hueOf(c.tmdbId)} 55% 20%))"><span class="line" style:--em={wordEm(c.title)}>{c.title}</span></span>
    {#if st}<span class="s-badge s-c"><i style:--dot={TONES[st.tone]}></i>{st.text}</span>{:else if !here}<span class="s-badge s-c"><Sign n="plus" /></span>{/if}
    {#if part}<div class="bar"><i style="transform: scaleX({part})"></i></div>{/if}
  </div>
  <div class="tt"><b>{c.title}</b><span>{[c.year, kindWord({ kind: c.kind, is4k: request?.is4k })].filter(Boolean).join(' · ')}</span></div>
</a>

<style>
  .out {
    background-position: center;
    background-size: cover;
  }

  .plate {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    padding: var(--p-8);
    overflow: hidden;
    container-type: inline-size;
    font-weight: 600;
    text-align: center;
    color: var(--color-text-on-glass);
  }

  /* Breaks between words only, the longest one sets the size; what does not fit ends in dots. */
  .line {
    font-size: clamp(var(--p-11), 100cqw / var(--em), var(--p-17));
    line-height: 1.24;
    letter-spacing: 0;
    display: -webkit-box;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    overflow-wrap: normal;
    word-break: normal;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 4;
    line-clamp: 4;
  }

  .out:global(.has-art) .plate {
    display: none;
  }

  .s-badge {
    white-space: nowrap;
  }

  /* The longest word ("fehlgeschlagen") fits the tile of a phone. */
  @media (max-width: 759px) {
    .s-badge {
      top: var(--p-5);
      right: var(--p-5);
      gap: var(--p-4);
      padding: 0 var(--p-5);
      font-size: var(--p-12);
    }
  }
</style>
