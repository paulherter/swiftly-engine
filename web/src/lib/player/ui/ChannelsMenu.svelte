<script lang="ts">
  import { v1 } from '#lib/api/client';
  import type { LiveChannel } from '#lib/api/livetv';
  import FullMenu from './FullMenu.svelte';
  import Loader from './Loader.svelte';
  import MenuRow from './MenuRow.svelte';
  import { t } from '#lib/i18n';

  // "Sender": every channel with what runs there now, the running one marked. A long list grows page by page.
  let { id, onclose, onpick }: { /** the running channel */ id: string; onclose: () => void; onpick: (id: string) => void } = $props();

  let list = $state.raw<LiveChannel[]>([]);
  let at = $state<'loading' | 'failed' | 'ready'>('loading');
  let shut = false;
  async function read() {
    at = 'loading';
    list = [];
    try {
      let cursor: string | undefined;
      do {
        const page = await v1.liveChannels({ limit: 500, cursor });
        if (shut) return;
        list = [...list, ...page.items];
        cursor = page.nextCursor;
        at = 'ready';
      } while (cursor);
    } catch {
      if (!shut && !list.length) at = 'failed';
    }
  }
  $effect(() => {
    void read();
    return () => void (shut = true);
  });
  /** The list opens with the running channel in its middle. */
  const middle = (el: HTMLElement) => el.querySelector('[aria-checked=true]')?.scrollIntoView({ block: 'center' });
</script>

<FullMenu title={t('Sender')} {onclose}>
  {#if at === 'ready'}
    <div class="channels" role="menu" aria-label={t('Sender')} data-scrolls {@attach middle}>
      {#each list as c (c.id)}<MenuRow label={c.name} tech={c.now?.title} on={c.id === id} onclick={() => onpick(c.id)} />{/each}
    </div>
  {:else if at === 'loading'}
    <div class="wait" aria-busy="true"><Loader /></div>
  {:else}
    <div class="wait"><MenuRow label={t('Nochmal versuchen')} on={false} onclick={() => void read()} /></div>
  {/if}
</FullMenu>

<style>
  .channels {
    width: min(var(--player-menu-list), 100%);
    max-height: 100%;
    margin: auto;
    overflow-y: auto;
    overscroll-behavior: contain;
    scrollbar-width: none;
    touch-action: pan-y;
  }
  .wait {
    display: grid;
    flex: 1;
    place-items: center;
  }
</style>
