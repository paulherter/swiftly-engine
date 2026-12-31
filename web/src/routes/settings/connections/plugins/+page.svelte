<script lang="ts">
  import { onMount } from 'svelte';
  import { pluginsApi, type Plugin, type PluginSource } from '#lib/api/plugins';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { href } from '#lib/settings/pages';
  import { offerFor, pluginLine } from '#lib/settings/plugin-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<Plugin[]>>(loading);
  let sources = $state<PluginSource[]>([]);
  async function load() {
    view = loading;
    view = await settle(() => pluginsApi.list());
    // Nobody is asked while there is nothing to update.
    if (view.kind === 'ready' && view.data.length) sources = await pluginsApi.catalog().catch(() => []);
  }
  onMount(() => void load());
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(list)}
    <Cells>
      {#each list as x (x.id)}
        <Cell n="box" title={x.name} sub={pluginLine(x, offerFor(x, sources))} badSub={x.stopped !== null} value={x.enabled ? '' : t('Aus')} end="go" href={href(`connections/plugins/${x.id}`)} />
      {:else}<Cell tone="nix" title={t('Noch keine Plugins')} />{/each}
      <Cell n="plus" tone="add" title={t('Plugin hinzufügen')} href={href('connections/plugins/add')} />
    </Cells>
  {/snippet}
</Wait>
