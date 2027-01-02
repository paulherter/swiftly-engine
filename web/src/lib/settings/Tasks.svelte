<script lang="ts">
  // The background jobs. What keeps the database and the disk in order is one row here and a list of its own (`upkeep`).
  import { onMount } from 'svelte';
  import { admin, type AdminTask, type NightWindow } from '../api/admin';
  import { errorText } from '../api/error-text';
  import { t } from '../i18n';
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import Sign from '../parts/Sign.svelte';
  import { toast } from '../parts/toast';
  import Form from './Form.svelte';
  import { clockMinutes, clockText, timeLine } from './person-rules';
  import { failed, isUpkeep, share, taskGroups, taskLine, taskName } from './task-rules';
  import { href } from './pages';
  import Wait from './Wait.svelte';
  import { settle, loading, type Load } from '../state/load';

  let { upkeep = false }: { upkeep?: boolean } = $props();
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
    {@const own = list.filter((x) => isUpkeep(x) === upkeep)}
    {@const kept = upkeep ? [] : list.filter(isUpkeep)}
    {#if night && !upkeep}<Cells><Cell n="moon" title={t('Nachtfenster')} value={timeLine(night)} end={night.fixed ? undefined : 'go'} onclick={night.fixed ? undefined : () => (moving = true)} /></Cells>{/if}
    {#each taskGroups(own) as [title, items] (title)}
      <Cells title={upkeep ? undefined : title}>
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
    {:else}{#if !kept.length}<Cells><Cell tone="nix" title={t('Keine Aufgaben')} /></Cells>{/if}{/each}
    {#if kept.length}
      {@const wrong = kept.find(failed)}
      <Cells><Cell n={wrong ? 'warnO' : 'clock'} title={t('Wartung')} sub={wrong ? `${taskName(wrong)}: ${taskLine(wrong)}` : undefined} badSub value={kept.some((x) => x.state === 'running') ? t('Läuft') : ''} end="go" href={href('system/tasks/upkeep')} /></Cells>
    {/if}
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
