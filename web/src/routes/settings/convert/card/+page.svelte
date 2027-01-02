<script lang="ts">
  // What the graphics card can do, as the check of the server found out.
  import { onMount } from 'svelte';
  import { admin, type HardwareView } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import { cardProblem, codecs } from '#lib/settings/convert-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  let view = $state<Load<HardwareView>>(loading);
  async function load(quiet = false) {
    if (!quiet) view = loading;
    const next = await settle(() => admin.hardware());
    if (!quiet || next.kind === 'ready') view = next;
  }
  onMount(() => {
    void load();
    // The check ends on its own.
    const timer = setInterval(() => void (!document.hidden && load(true)), 5000);
    return () => clearInterval(timer);
  });
  async function test() {
    try {
      view = { kind: 'ready', data: await admin.hardwareTest() };
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const yes = (on: boolean) => (on ? t('Ja') : t('Nein'));
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(hw)}
    {#each hw.report?.devices ?? [] as d, i (d.node ?? i)}
      <Cells>
        <Cell n="monitorplay" title={d.name ?? d.vendor} value={d.method ? d.method.toUpperCase() : t('Prozessor')} sub={cardProblem(d.errors[0]?.hint)} badSub />
        <Cell n="eye" title={t('Liest')} value={codecs(d, 'dec')} />
        <Cell n="pencil" title={t('Schreibt')} value={codecs(d, 'enc')} />
        <Cell n="palette" title={t('HDR zu SDR')} value={yes(!!d.tonemap)} />
        <Cell n="gauge" title={t('Sparmodus')} value={yes(d.lowPower)} />
      </Cells>
    {:else}<Cells><Cell n="warnO" title={t('Keine Grafikkarte erkannt')} sub={cardProblem(hw.report?.hint) || t('Der Prozessor rechnet.')} badSub={!!cardProblem(hw.report?.hint)} /></Cells>{/each}
    <Cells><Cell n="reload" title={hw.testing ? t('Prüfung läuft …') : t('Nochmal prüfen')} verb={t('Prüfen')} disabled={hw.testing} onclick={() => void test()} /></Cells>
  {/snippet}
</Wait>
