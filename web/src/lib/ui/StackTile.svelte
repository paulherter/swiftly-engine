<script module lang="ts">
  import type { Item } from '../api/types';

  type Members = { kind: 'loading' } | { kind: 'ready'; total: number; first?: Item } | { kind: 'failed' };
  // What each tile showed last, by its address: on the way back it is there at once and is asked for behind. Signing out loads the page anew.
  const known = new Map<string, Members>();
</script>

<script lang="ts">
  import { untrack } from 'svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { titleCount } from '../list-rules';
  import { t } from '../i18n';
  import Art from './Art.svelte';

  // A collection or a playlist among others: the poster of its first title, the name, how many are in it.
  let { name, href, total, load }: { name: string; href: string; /** known before the titles are */ total?: number; load: () => Promise<{ total: number; first?: Item }> } = $props();
  let members = $state.raw<Members>(untrack(() => known.get(href)) ?? { kind: 'loading' });
  let el: HTMLElement | undefined = $state();

  // The first title loads when the tile comes near the screen, so a long list does not fire all calls at once.
  $effect(() => {
    if (!el) return;
    if (total === 0) return void (members = { kind: 'ready', total: 0 });
    const [ask, key] = [load, href];
    const io = new IntersectionObserver(
      (es) => {
        if (!es.some((e) => e.isIntersecting)) return;
        io.disconnect();
        ask().then(
          (m) => known.set(key, (members = { kind: 'ready', ...m })),
          () => members.kind === 'ready' || (members = { kind: 'failed' })
        );
      },
      { rootMargin: '400px' }
    );
    io.observe(el);
    return () => io.disconnect();
  });
  const first = $derived(members.kind === 'ready' ? members.first : undefined);
  const n = $derived(total ?? (members.kind === 'ready' ? members.total : undefined));
</script>

<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
<a class="tile" {href} bind:this={el}>
  <div class="pic s-c" class:sk={members.kind === 'loading'}>
    {#if first}<Art id={first.id} kind="primary" width={320} of={first} color={first.images?.primary?.color ?? first.image?.color} symbol={first.kind === 'movie' ? 'film' : 'tv'} />
    {:else if members.kind !== 'loading'}<span class="dull"><Sign n="playlist" /></span>{/if}
  </div>
  <div class="tt"><b>{name}</b><span>{n === undefined ? '' : titleCount(n)}</span></div>
</a>

<style>
  .dull {
    --s: var(--p-36);

    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    background: var(--color-surface-raised);
    color: var(--color-text-tertiary);
  }
</style>
