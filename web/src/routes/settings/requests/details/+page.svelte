<script lang="ts">
  // The value for requests that the server takes by itself.
  import { onMount } from 'svelte';
  import { admin } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import AllAuto from '#lib/settings/AllAuto.svelte';
  import Choice from '#lib/settings/Choice.svelte';
  import { detailList } from '#lib/settings/detail-rules';
  import { afterDays, ownStuck, STUCK } from '#lib/settings/quota';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  let view = $state<Load<number>>(loading);
  async function load() {
    view = loading;
    view = await settle(() => admin.wishStuck());
  }
  onMount(() => void load());
  async function save(days: number) {
    const was = view;
    view = { kind: 'ready', data: days };
    try {
      await admin.wishSetStuck(days);
    } catch {
      view = was;
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(days)}
    <Cells><Choice n="hist" title={t('Hängende Anfragen aufgeben')} list={detailList(STUCK, [3, 14, 30], ownStuck(days), afterDays)} value={ownStuck(days)} change={(n) => void save(n ?? STUCK)} /></Cells>
    <AllAuto own={[ownStuck(days)]} back={() => void save(STUCK)} />
  {/snippet}
</Wait>
