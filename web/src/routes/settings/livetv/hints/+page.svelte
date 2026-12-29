<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type LiveOverview } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import { channelNotes } from '#lib/livetv-rules';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  let view = $state<Load<LiveOverview>>(loading);
  async function load() {
    view = loading;
    view = await settle(() => admin.livetv());
  }
  onMount(() => void load());
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(o)}
    <Cells>
      {#each channelNotes(o.tuners) as n (n.key)}<Cell n="warnO" title={t(n.note)} sub={n.names.join(', ')} />{:else}<Cell tone="nix" title={t('Keine Hinweise')} />{/each}
    </Cells>
  {/snippet}
</Wait>
