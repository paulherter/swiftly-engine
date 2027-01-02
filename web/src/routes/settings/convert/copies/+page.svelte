<script lang="ts">
  import { onMount } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { admin, type OptimizedView } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import { percent, size } from '#lib/format';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import Choice from '#lib/settings/Choice.svelte';
  import { heights, numbers } from '#lib/settings/convert-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  let view = $state<Load<OptimizedView>>(loading);
  const titles = new SvelteMap<string, string>();
  async function load() {
    view = loading;
    view = await settle(() => admin.optimized());
    if (view.kind !== 'ready') return;
    for (const id of new Set(view.data.versions.map((v) => v.itemId))) void v1.item(id).then((i) => titles.set(id, i.title), () => undefined);
  }
  onMount(() => void load());

  async function cap(capPercent: number) {
    try {
      view = { kind: 'ready', data: await admin.patchOptimized({ capPercent }) };
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  async function drop(fileId: string) {
    try {
      await admin.optimizedDelete(fileId);
      if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, versions: view.data.versions.filter((v) => v.fileId !== fileId) } };
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(o)}
    <Cells><Choice n="drives" title={t('Speicherplatz höchstens')} sub={t('{n} von {total}', { n: size(o.usedBytes), total: size(o.capBytes) })} level list={numbers([5, 10, 20, 30, 50], o.capPercent, percent)} value={o.capPercent} change={(n) => void cap(n)} /></Cells>
    <Cells>
      {#each o.versions as x (x.fileId)}
        {@const title = titles.get(x.itemId) ?? t('Film')}
        <Cell n="film2" {title} sub={x.state === 'failed' ? (x.error ?? t('Fehlgeschlagen')) : `${heights(x.levels)} · ${size(x.bytes)}`} badSub={x.state === 'failed'}>
          {#snippet tail()}<button type="button" class="s-b" aria-label={t('{name} löschen', { name: title })} onclick={() => void drop(x.fileId)}><Sign n="close" /></button>{/snippet}
        </Cell>
      {:else}<Cell tone="nix" title={t('Keine Kopien')} />{/each}
    </Cells>
  {/snippet}
</Wait>
