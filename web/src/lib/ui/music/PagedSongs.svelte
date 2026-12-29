<script lang="ts">
  import type { TrackRow } from '../../api/music';
  import type { Pager } from '../../state/pager.svelte';
  import { t } from '../../i18n';
  import Songs from './Songs.svelte';

  // A long list of songs that loads on as it is scrolled.
  let { list, source = '', here = '' }: { list: Pager<TrackRow>; source?: string; here?: string } = $props();
  let end: HTMLElement | undefined = $state();
  $effect(() => {
    void list.items.length;
    if (!end) return;
    const io = new IntersectionObserver((es) => es.some((e) => e.isIntersecting) && void list.loadMore(), { rootMargin: '900px' });
    io.observe(end);
    return () => io.disconnect();
  });
</script>

<Songs tracks={list.items} {source} {here} />
<div bind:this={end}></div>
{#if list.tail === 'failed'}<button type="button" class="s-again" onclick={() => void list.loadMore()}>{t('Mehr laden')}</button>{/if}
