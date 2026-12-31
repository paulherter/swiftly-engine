<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type AdminTask, type NightWindow } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';
  import { clockMinutes, clockText, timeLine } from '#lib/settings/person-rules';
  import { failed, share, taskGroups, taskLine, taskName } from '#lib/settings/task-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { features } from '#lib/state/features.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<AdminTask[]>>(loading);
  let busy = $state<Record<string, boolean>>({});
  let night = $state<NightWindow | null>(null);
  let moving = $state(false);
  async function load() {
    view = loading;
    view = await settle(async () => {
      const r = await admin.tasks();
      night = r.nightWindow ?? null;
      return r.tasks;
    });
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

  async function move(v: Record<string, string>) {
    const [from, to] = [clockMinutes(v.from), clockMinutes(v.to)];
    if (from === undefined || to === undefined) return t('Uhrzeit wie 16:00.');
    if (from % 1440 === to % 1440) return t('„Von“ und „Bis“ sind gleich.');
    try {
      night = await admin.setNightWindow({ startMinute: from, endMinute: to });
    } catch (e) {
      return errorText(e);
    }
  }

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
    {#if night}<Cells><Cell n="moon" title={t('Nachtfenster')} value={timeLine(night)} end={night.fixed ? undefined : 'go'} onclick={night.fixed ? undefined : () => (moving = true)} /></Cells>{/if}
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
{#if moving && night}
  <Form
    title={t('Nachtfenster')}
    ok={t('Speichern')}
    fields={[
      { key: 'from', label: t('Von'), value: clockText(night.startMinute), max: 5 },
      { key: 'to', label: t('Bis'), value: clockText(night.endMinute), max: 5 }
    ]}
    save={move}
    close={() => (moving = false)}
  />
{/if}
