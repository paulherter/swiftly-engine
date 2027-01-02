<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type HardwareView, type OptimizedView, type TranscodingPatch, type TranscodingView } from '#lib/api/admin';
  import { size } from '#lib/format';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import { cardName, cardTrouble, copyCount, forWhom } from '#lib/settings/convert-rules';
  import { decisionLine, ran } from '#lib/settings/decision-line';
  import DetailRow from '#lib/settings/DetailRow.svelte';
  import { href } from '#lib/settings/pages';
  import PickSheet from '#lib/settings/PickSheet.svelte';
  import { ownTuning } from '#lib/settings/tuning-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<TranscodingView>>(loading);
  let hw = $state<HardwareView | null>(null);
  let opt = $state<OptimizedView | null>(null);
  /** Who can be chosen for the smaller copies; null = not known yet. */
  let people = $state<[string, string][] | null>(null);
  let picking = $state(false);
  let allFilms = $state(false);
  const no = () => toast(t('Das hat nicht geklappt'), 'warn');

  let saving = 0;
  async function load(quiet = false) {
    if (!quiet) view = loading;
    const from = saving;
    const next = await settle(() => admin.transcoding());
    // An answer from before a change must not turn the switch back.
    if (from === saving && (!quiet || next.kind === 'ready')) view = next;
    hw = await admin.hardware().catch(() => hw);
    opt = await admin.optimized().catch(() => opt);
    people ??= await admin.people().then(({ users }) => users.filter((p) => !p.isDisabled).map((p): [string, string] => [p.id, p.name]), () => null);
  }
  onMount(() => {
    void load();
    // The test and what is running change on their own.
    const timer = setInterval(() => {
      if (!document.hidden) void load(true);
    }, 5000);
    return () => clearInterval(timer);
  });

  async function save(p: TranscodingPatch) {
    if (view.kind !== 'ready') return;
    const was = view.data;
    const enabled = p.enabled;
    saving += 1;
    view = { kind: 'ready', data: { ...was, enabled: enabled ?? was.enabled } };
    try {
      view = { kind: 'ready', data: await admin.patchTranscoding(p) };
    } catch {
      view = { kind: 'ready', data: was };
      no();
    }
    saving += 1;
  }
  async function change(run: () => Promise<OptimizedView>) {
    try {
      opt = await run();
    } catch {
      no();
    }
  }
  function choose(slowUsers: string[], before: string[]) {
    picking = false;
    // Nobody is the same as off.
    if (slowUsers.join() !== before.join()) void change(() => admin.patchOptimized({ enabled: slowUsers.length > 0, slowUsers }));
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(v)}
    <Cells>
      <Cell n="sync" title={t('Live-Transcoding')} sub={v.available ? (!v.enabled && v.hint ? t('Ein Gerät hätte gerade Transcoding gebraucht.') : undefined) : t('Auf dem Server fehlt ffmpeg.')} badSub on={v.enabled} onclick={() => void save({ enabled: !v.enabled })} />
      {#if v.enabled}<Cell n="monitorplay" title={t('Grafikkarte')} value={cardName(hw)} sub={cardTrouble(hw)} badSub end="go" href={href('convert/card')} />{/if}
    </Cells>
    {#if opt}
      {@const o = opt}
      {@const chosen = o.enabled ? o.slowUsers.filter((id) => !people || people.some(([p]) => p === id)) : []}
      {@const done = copyCount(o.versions)}
      <Cells title={t('Kleinere Kopien')}>
        <Cell n="people" title={t('Nachts vorbereiten für')} sub={v.enabled ? undefined : t('Live-Transcoding ist aus')} value={people ? forWhom(people, v.enabled ? chosen : []) : undefined} end="menu" disabled={!people || !v.enabled} onclick={() => (picking = true)} />
        {#if chosen.length || o.versions.length}<Cell n="film2" title={t('Fertige Kopien')} sub={done.failed ? t('{n} fehlgeschlagen', { n: done.failed }) : undefined} badSub value={done.ready ? `${done.ready} · ${size(done.bytes)}` : t('Keine')} end="go" href={href('convert/copies')} />{/if}
      </Cells>
      {#if picking && people}<PickSheet title={t('Nachts vorbereiten für')} list={people} {chosen} done={(v) => choose(v, chosen)} />{/if}
    {/if}
    {#if v.playDecisions?.length}
      {@const films = v.playDecisions}
      <Cells title={t('Letzte Filme')}>
        {#each allFilms ? films : films.slice(0, 5) as d, i (i)}<Cell n="playO" title={d.title ?? t('Unbekannter Titel')} sub={decisionLine(d)} value={ran(d)} />{/each}
        {#if films.length > 5}<Cell n="stack" title={allFilms ? t('Weniger zeigen') : t('Alle {n} zeigen', { n: films.length })} onclick={() => (allFilms = !allFilms)} />{/if}
      </Cells>
    {/if}
    <DetailRow to="convert" own={[v.details.hevcOutput.own, v.details.maxConcurrent.own, v.details.maxPerUser.own, v.details.minFreeGb.own, ...ownTuning(v.tuning)]} />
  {/snippet}
</Wait>
