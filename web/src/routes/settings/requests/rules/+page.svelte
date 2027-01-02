<script lang="ts">
  // The rules for requests, in the order they are asked: the first one that fits decides.
  import { onMount } from 'svelte';
  import { admin, type OverrideRule } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import DragRows from '#lib/settings/DragRows.svelte';
  import { href } from '#lib/settings/pages';
  import { ruleLine } from '#lib/settings/rule-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  type Saved = OverrideRule & { id: string };
  type Data = { rules: Saved[]; people: [string, string][] };
  let view = $state<Load<Data>>(loading);
  let words = $state<Record<number, string>>({});
  async function load() {
    view = loading;
    view = await settle(async () => {
      const [rules, all] = await Promise.all([admin.wishOverrides(), admin.users()]);
      return { rules: rules as Saved[], people: all.map((p): [string, string] => [p.id, p.name]) };
    });
    const ids = view.kind === 'ready' ? [...new Set(view.data.rules.flatMap((r) => r.keywords))].slice(0, 50) : [];
    if (ids.length) void admin.keywordNames(ids).then((l) => (words = Object.fromEntries(l.map((k) => [k.id, k.name]))), () => undefined);
  }
  onMount(() => void load());
  async function commit(rules: Saved[]) {
    if (view.kind !== 'ready') return;
    const was = view.data;
    view = { kind: 'ready', data: { ...was, rules } };
    try {
      await admin.wishSetOverrides(rules);
    } catch {
      view = { kind: 'ready', data: was };
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    <Cells>
      {#if d.rules.length}
        <DragRows rows={d.rules} name={(r) => r.name} label={t('Sonderregeln')} {commit}>
          {#snippet row(r)}
            <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
            <a class="s-ct" href={href(`requests/rules/${r.id}`)}><b>{r.name}</b><small>{ruleLine(r, d.people, words)}</small></a>
            {#if !r.enabled}<span class="s-cv">{t('Aus')}</span>{/if}
          {/snippet}
        </DragRows>
      {:else}<Cell tone="nix" title={t('Noch keine Regel')} />{/if}
      <Cell n="plus" tone="add" title={t('Regel hinzufügen')} href={href('requests/rules/new')} />
    </Cells>
  {/snippet}
</Wait>
