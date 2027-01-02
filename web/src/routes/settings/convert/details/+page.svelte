<script lang="ts">
  // The values of the transcoder for unusual servers. Each stands on automatic until somebody sets it.
  import { onMount } from 'svelte';
  import { admin, type TranscodingPatch, type TranscodingView, type Tuning } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import AllAuto from '#lib/settings/AllAuto.svelte';
  import Choice from '#lib/settings/Choice.svelte';
  import { namesOf } from '#lib/settings/arr-rules';
  import { byItself, detailList } from '#lib/settings/detail-rules';
  import PickSheet from '#lib/settings/PickSheet.svelte';
  import { AHEAD, CRF, offCard, offCardOf, ownTuning, PRESET, PRESETS, presetWord, QUALITY, qualityWord, withOffCard, withTuning } from '#lib/settings/tuning-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  let view = $state<Load<TranscodingView>>(loading);
  /** A limit was changed: it counts after the next start. */
  let later = $state(false);
  let picking = $state(false);
  async function load() {
    view = loading;
    view = await settle(() => admin.transcoding());
  }
  onMount(() => void load());
  async function save(p: TranscodingPatch) {
    try {
      view = { kind: 'ready', data: await admin.patchTranscoding(p) };
      if (Object.keys(p).some((k) => k.startsWith('max') || k === 'minFreeGb') || p.automatic?.some((k) => k.startsWith('max') || k === 'minFreeGb')) later = true;
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const set = (key: keyof TranscodingPatch, v: string | number | boolean | null) => void save(v === null ? { automatic: [key] } : { [key]: v });
  const onOff = (v: boolean) => (v ? t('Ein') : t('Aus'));
  const tune = (tuning: Tuning) => void save({ tuning });
  const seconds = (n: number) => `${n} s`;
  const gb = (n: number) => `${n} GB`;
</script>

<Wait {view} again={() => void load()}>
  {#snippet children({ details: d, tuning: u })}
    {@const name = (id: string) => (id === 'none' ? t('Nur Prozessor') : (d.cards.find((x) => x.id === id)?.name ?? id))}
    {@const own = [d.hevcOutput.own, d.maxConcurrent.own, d.maxPerUser.own, d.minFreeGb.own, ...ownTuning(u)]}
    {@const off = u ? offCardOf(u) : []}
    <Cells>
      {#if u && (d.cards.length || u.card)}
        <Choice n="monitorplay" title={t('Umwandeln mit')} list={detailList(d.cards[0]?.id ?? 'none', [...d.cards.map((x) => x.id), 'none'], u.card ?? null, name)} value={u.card ?? null} change={(v) => tune(withTuning(u, 'card', v))} />
        {#if u.card !== 'none'}<Cell n="sliders" title={t('Ohne Grafikkarte umwandeln')} sub={off.length ? namesOf(offCard(), off) : undefined} value={off.length ? '' : t('Nichts')} end="menu" onclick={() => (picking = true)} />{/if}
        {#if d.cards.some((x) => x.vendor === 'intel')}<Choice n="moon" title={t('Stromsparmodus der Intel-Karte')} list={[[false, t('Automatisch')], [true, t('Aus')]]} value={!!u.lowPowerOff} change={(v) => tune({ ...u, lowPowerOff: v })} />{/if}
      {/if}
      <Choice n="film2" title={t('In HEVC umwandeln')} list={detailList(d.hevcOutput.automatic, [true, false], d.hevcOutput.own, onOff)} value={d.hevcOutput.own} change={(v) => set('hevcOutput', v)} />
      {#if u}<Choice n="ff" title={t('Im Voraus umwandeln')} list={detailList(AHEAD, [10, 30, 60, 120, 300], u.aheadSeconds ?? null, seconds)} value={u.aheadSeconds ?? null} change={(v) => tune(withTuning(u, 'aheadSeconds', v))} />{/if}
    </Cells>
    {#if u && picking}<PickSheet title={t('Ohne Grafikkarte umwandeln')} list={offCard()} chosen={off} done={(v) => ((picking = false), v.join() !== off.join() && tune(withOffCard(u, v)))} />{/if}
    {#if u}
      <Cells title={t('Auf dem Prozessor')}>
        <Choice n="gauge" title={t('Tempo')} list={detailList(PRESET, PRESETS, u.cpuPreset ?? null, presetWord)} value={u.cpuPreset ?? null} change={(v) => tune(withTuning(u, 'cpuPreset', v))} />
        <Choice n="image" title={t('Qualität')} list={detailList(CRF, QUALITY, u.cpuCrf ?? null, qualityWord)} value={u.cpuCrf ?? null} change={(v) => tune(withTuning(u, 'cpuCrf', v))} />
        <Choice n="stack" title={t('Kerne pro Film')} list={[[null, byItself(t('Alle'))], ...detailList(0, [1, 2, 4, 8, 16], u.cpuThreads ?? null, String).slice(1)]} value={u.cpuThreads ?? null} change={(v) => tune(withTuning(u, 'cpuThreads', v))} />
      </Cells>
    {/if}
    <!-- design: allow a fact: nothing changes before the restart -->
    <Cells title={t('Grenzen')} foot={later ? t('Gilt ab dem nächsten Start des Servers.') : undefined}>
      <Choice n="stack" title={t('Filme gleichzeitig')} list={detailList(d.maxConcurrent.automatic, [1, 2, 3, 4, 6, 8], d.maxConcurrent.own, String)} value={d.maxConcurrent.own} change={(v) => set('maxConcurrent', v)} />
      <Choice n="person" title={t('Filme pro Person')} list={detailList(d.maxPerUser.automatic, [1, 2, 3, 4], d.maxPerUser.own, String)} value={d.maxPerUser.own} change={(v) => set('maxPerUser', v)} />
      <Choice n="drives" title={t('Platz freihalten')} list={detailList(d.minFreeGb.automatic, [1, 2, 5, 10, 20, 50, 100], d.minFreeGb.own, gb)} value={d.minFreeGb.own} change={(v) => set('minFreeGb', v)} />
    </Cells>
    <AllAuto {own} back={() => void save({ automatic: ['hevcOutput', 'maxConcurrent', 'maxPerUser', 'minFreeGb'], ...(u && ownTuning(u).some((x) => x !== null) ? { tuning: {} } : {}) })} />
  {/snippet}
</Wait>
