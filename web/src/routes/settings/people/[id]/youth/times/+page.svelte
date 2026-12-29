<script lang="ts">
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import Form from '#lib/settings/Form.svelte';
  import { DAYS, clockMinutes, timeLine } from '#lib/settings/person-rules';
  import { one } from '#lib/settings/person.svelte';
  import { place } from '#lib/settings/place.svelte';
  $effect(() => void (place.title = t('Zeiten')));

  let adding = $state(false);
  const all = $derived(one.view.kind === 'ready' ? one.view.data.p.accessSchedules : []);
  const day = (id: string) => DAYS().find(([x]) => x === id)?.[1] ?? id;
  async function add(v: Record<string, string>) {
    const from = clockMinutes(v.from);
    const to = clockMinutes(v.to);
    if (from === undefined || to === undefined) return t('Uhrzeit wie 16:00.');
    if (from >= to) return t('„Bis“ muss nach „Von“ liegen.');
    if (!(await one.set({ accessSchedules: [...all, { day: v.day, startMinute: from, endMinute: to }] }))) return t('Das hat nicht geklappt');
  }
</script>

{#if one.view.kind === 'ready'}
  <Cells foot={t('Uhrzeit des Servers: {zone}', { zone: one.view.data.zone })}>
    {#each all as w, i (i)}
      <Cell n="clock" title={day(w.day)} sub={timeLine(w)}>
        {#snippet tail()}<button type="button" class="s-b" aria-label={t('{name} entfernen', { name: day(w.day) })} onclick={() => void one.set({ accessSchedules: all.filter((_, j) => j !== i) })}><Sign n="close" /></button>{/snippet}
      </Cell>
    {:else}<Cell tone="nix" title={t('Jederzeit')} />{/each}
    <Cell n="plus" tone="add" title={t('Zeit hinzufügen')} onclick={() => (adding = true)} />
  </Cells>
{/if}
{#if adding}
  <Form
    title={t('Zeit hinzufügen')}
    ok={t('Hinzufügen')}
    fields={[
      { key: 'day', label: t('Tag'), list: DAYS() },
      { key: 'from', label: t('Von'), value: '16:00', max: 5 },
      { key: 'to', label: t('Bis'), value: '20:00', max: 5 }
    ]}
    save={add}
    close={() => (adding = false)}
  />
{/if}
