<script lang="ts">
  // A chart that stays in the library by itself: off, or which one, how much of it and in which quality. Every change is saved at once.
  import { onMount } from 'svelte';
  import { admin, type KeptCharts } from '../api/admin';
  import { t } from '../i18n';
  import Cells from '../parts/Cells.svelte';
  import { toast } from '../parts/toast';
  import Choice from './Choice.svelte';
  import { chartsLine, oneOf } from './lidarr-rules';
  let { profiles }: { profiles: { id: number; name: string }[] | undefined } = $props();

  let now = $state<KeptCharts | null>(null);
  const load = async () => void (now = await admin.charts().catch(() => null));
  let odd = $state(false);
  onMount(async () => {
    await load();
    odd = !!now?.qualityProfileId;
  });
  async function set(patch: Partial<KeptCharts>) {
    if (!now) return;
    now = { ...now, ...patch };
    const { range, count, qualityProfileId } = now;
    try {
      await admin.chartsSave({ range, count, qualityProfileId });
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
      await load();
    }
  }
  const RANGES: [KeptCharts['range'], string][] = [
    [null, t('Aus')],
    ['week', t('Woche')],
    ['month', t('Monat')],
    ['year', t('Jahr')]
  ];
  const quality = $derived<[number | null, string][]>([[null, t('Wie bei Anfragen')], ...(now?.qualityProfileId ? oneOf(profiles, now.qualityProfileId) : (profiles ?? []).map((p): [number, string] => [p.id, p.name]))]);
</script>

{#if now}
  <Cells>
    <Choice n="chart" title={t('Charts behalten')} sub={chartsLine(now)} list={RANGES} value={now.range} change={(range) => void set({ range })} />
    {#if now.range}
      <Choice n="list" title={t('Songs')} list={[10, 25, 50].map((n): [number, string] => [n, String(n)])} value={now.count} change={(count) => void set({ count })} />
      <!-- the charts come like a request; only who set something else before sees it -->
      {#if odd}<Choice n="sliders" title={t('Qualitätsprofil')} list={quality} value={now.qualityProfileId} disabled={!profiles} change={(qualityProfileId) => void set({ qualityProfileId })} />{/if}
    {/if}
  </Cells>
{/if}
