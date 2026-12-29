<script lang="ts">
  // The colour behind the pages of both halves, in the layout and outside of what moves when a page arrives (state/ground.svelte.ts).
  // `over`: the same picture once more above the page, only at its upper and lower edge: there a music page runs out into its ground.
  import { imageUrl } from '../api/client';
  import { ground, type GroundLook } from '../state/ground.svelte';
  import { page } from '$app/state';
  import { untrack } from 'svelte';

  let { over = false }: { over?: boolean } = $props();
  const at = (h: number, a: number) => `hsl(${h} 100% 72% / ${a})`;
  function paint(l: GroundLook): string | undefined {
    if (l.kind === 'light') return `radial-gradient(75% 50% at 50% 0, ${at(l.hue, 0.26)}, ${at(l.hue, 0.161)} 35%, ${at(l.hue, 0.057)} 70%, transparent)`;
    if (l.kind === 'tone') return `linear-gradient(hsl(${l.hue} 38% 9%), hsl(${l.hue} 34% 7.5%) 35%, var(--color-surface-base))`;
    return undefined;
  }

  const where = $derived(page.url.hash.split('?')[0]);
  $effect.pre(() => {
    const w = where;
    untrack(() => ground.open(w));
  });
  // The colour goes up with its page; written straight to the element, no new drawing per step. The sheet of a page that has gone keeps
  // the height it was left at.
  const els: Record<number, HTMLElement | undefined> = {};
  function rise(): void {
    for (const s of ground.sheets) if (s.page === ground.page) els[s.id]?.style.setProperty('--gone', String(Math.max(scrollY, 0)));
  }
  $effect(() => {
    void ground.sheets;
    rise();
  });
  const stand = (id: number) => (el: HTMLElement) => {
    els[id] = el;
    return () => void delete els[id];
  };
</script>

<svelte:window onscroll={rise} />

<div class="s-ground" class:s-over={over} aria-hidden="true">
  {#each ground.sheets as s (s.id)}
    <div {@attach stand(s.id)} class="s-sheet-{s.look.kind}" class:s-in={s.seen} onanimationend={(e) => !over && e.target === e.currentTarget && ground.covered(s.id)}>
      {#if 'cover' in s.look}<img src={imageUrl(s.look.cover.itemId, 'primary', 96, s.look.cover.tag)} alt="" decoding="async" onload={() => ground.seen(s.id)} onerror={() => ground.seen(s.id)} />
      {:else if 'hue' in s.look}<i style:background-image={paint(s.look)}></i>{/if}
    </div>
  {/each}
</div>
