<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type AdminTask } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import { failed, share, taskGroups, taskLine, taskName } from '#lib/settings/task-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { features } from '#lib/state/features.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<AdminTask[]>>(loading);
  let busy = $state<Record<string, boolean>>({});
  async function load() {
    view = loading;
    view = await settle(async () => (await admin.tasks()).tasks);
  }
  // A running job changes while somebody looks: the list stays on screen when one look fails.
  async function look() {
    const l = await admin.tasks().then((r) => r.tasks, () => null);
    if (l && view.kind === 'ready') view = { kind: 'ready', data: l };
  }
  onMount(() => {
    void load();
    const timer = setInterval(() => {
      if (!document.hidden && view.kind === 'ready' && view.data.some((x) => x.state === 'running')) void look();
    }, 2000);
    return () => clearInterval(timer);
  });

  async function act(x: AdminTask) {
    busy[x.key] = true;
    try {
      if (x.state === 'running') {
        const r = await admin.cancelTask(x.key);
        toast(r.cancelled ? t('Abgebrochen') : r.reason === 'unsupported' ? t('Das lässt sich nicht abbrechen.') : t('Läuft gerade nicht.'), r.cancelled ? 'tick' : 'warn');
      } else if (!(await admin.runTask(x.key)).started) toast(t('Läuft schon.'), 'warn');
    } catch (e) {
      toast(errorText(e), 'warn');
    }
    await look();
    busy[x.key] = false;
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(list)}
    {#each taskGroups(list, features.on('optimized-versions')) as [title, items] (title)}
      <Cells {title}>
        {#each items as x (x.key)}
          {@const on = x.state === 'running'}
          {@const p = on ? share(x.progress) : null}
          <Cell n={failed(x) ? 'warnO' : 'clock'} title={taskName(x)} sub={taskLine(x)} badSub={failed(x)}>
            {#snippet tail()}
              {#if on ? x.canCancel : x.canRun}<button type="button" class="s-b" disabled={busy[x.key]} aria-label={on ? t('{name} abbrechen', { name: taskName(x) }) : t('{name} starten', { name: taskName(x) })} onclick={() => void act(x)}><Sign n={on ? 'close' : 'play'} /></button>{/if}
              {#if p !== null}<i class="s-meter" style={`transform: scaleX(${p})`}></i>{/if}
            {/snippet}
          </Cell>
        {/each}
      </Cells>
    {:else}<Cells><Cell tone="nix" title={t('Keine Aufgaben')} /></Cells>{/each}
  {/snippet}
</Wait>
