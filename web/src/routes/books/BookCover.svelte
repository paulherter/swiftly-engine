<script lang="ts">
  import Icon from '#lib/ui/Icon.svelte';
  import { booksApi, type BookCard } from '#lib/api/books';

  // One cover for the list and the detail page. The box has the cover's real ratio before the picture arrives (no jump);
  // without a cover (or when it fails) the kind's symbol stays on the box.
  let { book, width = 360, eager = false }: { book: Pick<BookCard, 'id' | 'kind' | 'cover'>; width?: number; eager?: boolean } = $props();
  const ratio = $derived(book.cover?.width && book.cover.height ? `${book.cover.width} / ${book.cover.height}` : book.kind === 'audiobook' ? '1 / 1' : '2 / 3');
  const src = $derived(book.cover ? booksApi.coverUrl(book.id, book.cover.tag, width) : '');
  let failed = $state('');
  let shown = $state('');
</script>

<span class="cover" style:aspect-ratio={ratio} style:background-color={book.cover?.color}>
  <span class="sym" aria-hidden="true"><Icon lucide={book.kind === 'audiobook' ? 'headphones' : 'book-open'} role="hero" /></span>
  {#if src && failed !== src}
    <img class:loaded={shown === src} {src} alt="" loading={eager ? 'eager' : 'lazy'} decoding="async" onload={() => (shown = src)} onerror={() => (failed = src)} />
  {/if}
</span>

<style>
  .cover {
    position: relative;
    display: block;
    width: 100%;
    border-radius: var(--radius-small);
    background-color: var(--color-surface-group);
    overflow: hidden;
  }

  .sym {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    color: var(--color-text-tertiary);
  }

  img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain; /* the picture keeps its own ratio, never a crop */
    opacity: 0;
    transition: opacity var(--motion-fade);
  }

  img.loaded {
    opacity: 1;
  }

  @media (prefers-reduced-motion: reduce) {
    img {
      transition: none;
    }
  }
</style>
