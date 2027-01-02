<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type Outside as Way, type ServerInfo } from '#lib/api/admin';
  import { copyAddress } from '#lib/copy';
  import { t } from '#lib/i18n';
  import { OUTSIDE_URL } from '#lib/links';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { qrPath } from '#lib/qr';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import Outside from './Outside.svelte';

  let view = $state<Load<ServerInfo & { way: Way | null }>>(loading);
  async function load() {
    view = loading;
    view = await settle(async () => {
      const [server, way] = await Promise.all([admin.server(), admin.outside().then((w) => (w.available ? w : null), () => null)]);
      return { ...server, way };
    });
  }
  onMount(() => void load());
  // What Swiftly Player reads to find this server (the same scheme as the sign-in code).
  const code = (url: string) => qrPath(`swiftly://connect?server=${encodeURIComponent(url)}`);
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(s)}
    <Cells title={t('Im Heimnetz')}>
      {#if s.lanUrl}
        {@const url = s.lanUrl}
        {@const qr = code(url)}
        <Cell n="home" title={t('Adresse')} value={url.replace(/^https?:\/\//, '')} verb={t('Kopieren')} onclick={() => void copyAddress(url)}>{#snippet tail()}<Sign n="copy" />{/snippet}</Cell>
        <svg class="qr s-c" viewBox="-2 -2 {qr.size + 4} {qr.size + 4}" role="img" aria-label={t('QR-Code mit der Adresse')} shape-rendering="crispEdges"><path d={qr.path} /></svg>
      {:else}<Cell n="warnO" title={t('Adresse nicht gefunden')} />{/if}
    </Cells>
    <!-- without an address of its own the server only sees how this very page was opened -->
    {#if s.way}<Outside first={s.way} seen={s.proxy.seen} forwardedHost={s.proxy.forwardedHost} />{/if}
    <Cells><Cell n="external" title={t('Anleitung öffnen')} verb={t('Öffnen')} onclick={() => window.open(OUTSIDE_URL, '_blank', 'noopener')} /></Cells>
  {/snippet}
</Wait>

<style>
  .qr {
    --r: var(--r-l);

    display: block;
    width: var(--p-196);
    margin: var(--p-20) auto;
    background: var(--color-primary-fill);
    fill: var(--color-surface-base);
  }
</style>
