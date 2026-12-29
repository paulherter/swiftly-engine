<script lang="ts">
  // The rules for requests, in the order they are asked: the first one that fits decides.
  import { onMount } from 'svelte';
  import { admin, type OverrideRule } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { href } from '#lib/settings/pages';
  import { ruleLine } from '#lib/settings/rule-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  type Data = { rules: OverrideRule[]; people: [string, string][] };
  let view = $state<Load<Data>>(loading);
  async function load() {
    view = loading;
    view = await settle(async () => {
      const [rules, all] = await Promise.all([admin.wishOverrides(), admin.users()]);
      return { rules, people: all.map((p): [string, string] => [p.id, p.name]) };
    });
  }
  onMount(() => void load());
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    <Cells>
      {#each d.rules as r (r.id)}<Cell n="sliders" title={r.name} sub={ruleLine(r, d.people)} value={r.enabled ? '' : t('Aus')} end="go" href={href(`requests/rules/${r.id}`)} />
      {:else}<Cell tone="nix" title={t('Noch keine Regel')} />{/each}
      <Cell n="plus" tone="add" title={t('Regel hinzufügen')} href={href('requests/rules/new')} />
    </Cells>
  {/snippet}
</Wait>
