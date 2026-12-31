<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type HardwareView, type NowJob, type OptimizedView, type TranscodingPatch, type TranscodingView } from '#lib/api/admin';
  import { percent, size } from '#lib/format';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import Choice from '#lib/settings/Choice.svelte';
  import { cardProblem, codecs, copyCount, forWhom, numbers } from '#lib/settings/convert-rules';
  import { decisionLine, ran } from '#lib/settings/decision-line';
  import { href } from '#lib/settings/pages';
  import PickSheet from '#lib/settings/PickSheet.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { features } from '#lib/state/features.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<TranscodingView>>(loading);
  let hw = $state<HardwareView | null>(null);
  let opt = $state<OptimizedView | null>(null);
  let tested = $state(false);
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
    if (!features.ready) await features.refresh();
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
    const { enabled, ...limits } = p;
    saving += 1;
    view = { kind: 'ready', data: { ...was, enabled: enabled ?? was.enabled, limits: { ...was.limits, ...limits } } };
    try {
      view = { kind: 'ready', data: await admin.patchTranscoding(p) };
    } catch {
      view = { kind: 'ready', data: was };
      no();
    }
    saving += 1;
  }
  async function test() {
    try {
      hw = await admin.hardwareTest();
      tested = true;
    } catch {
      no();
    }
  }
  async function change(run: () => Promise<OptimizedView>) {
    try {
      opt = await run();
    } catch {
      no();
    }
  }
  const yes = (on: boolean) => (on ? t('Ja') : t('Nein'));
  const auto = (n: number) => (n === 0 ? t('Automatisch') : String(n));
  const job = (j: NowJob) => [j.user, t('{n} Min.', { n: Math.max(1, Math.round(j.runningSecs / 60)) })].join(' · ');
  function choose(slowUsers: string[], before: string[]) {
    picking = false;
    if (slowUsers.join() !== before.join()) void change(() => admin.patchOptimized({ slowUsers }));
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(v)}
    <Cells><Cell n="sync" title={t('Live-Transcoding')} sub={v.available ? (!v.enabled && v.hint ? t('Ein Gerät hätte gerade Transcoding gebraucht.') : undefined) : t('Auf dem Server fehlt ffmpeg.')} badSub on={v.enabled} onclick={() => void save({ enabled: !v.enabled })} /></Cells>
    {#if v.enabled}
      <Cells title={t('Hardware')} foot={tested && !hw?.testing ? t('Gilt ab dem nächsten Start des Servers.') : undefined}>
        {#each hw?.report?.devices ?? [] as d, i (d.node ?? i)}
          <Cell n="monitorplay" title={d.name ?? d.vendor} value={d.method ? d.method.toUpperCase() : t('Prozessor')} sub={cardProblem(d.errors[0]?.hint)} badSub />
          <Cell n="eye" title={t('Liest')} value={codecs(d, 'dec')} />
          <Cell n="pencil" title={t('Schreibt')} value={codecs(d, 'enc')} />
          <Cell n="palette" title={t('HDR zu SDR')} value={yes(!!d.tonemap)} />
          <Cell n="gauge" title={t('Sparmodus')} value={yes(d.lowPower)} />
        {:else}<Cell n="warnO" title={t('Keine Grafikkarte erkannt')} sub={cardProblem(hw?.report?.hint) || t('Der Prozessor rechnet.')} badSub={!!cardProblem(hw?.report?.hint)} />{/each}
        <Cell n="reload" title={hw?.testing ? t('Prüfung läuft …') : t('Nochmal prüfen')} verb={t('Prüfen')} disabled={hw?.testing} onclick={() => void test()} />
      </Cells>
      <Cells title={t('Gerade aktiv')}>
        {#each v.nowTranscoding as j, i (i)}
          <Cell n="playO" title={j.title ?? t('Unbekannter Titel')} sub={job(j)} value={j.kind === 'remux' ? t('Neu verpackt') : t('Video')} />
        {:else}<Cell tone="nix" title={t('Gerade nichts')} />{/each}
      </Cells>
      {#if features.on('convert-limits')}
        <Cells title={t('Grenzen')} foot={v.limits.appliesAtNextStart ? t('Gilt ab dem nächsten Start des Servers.') : undefined}>
          <Choice n="stack" title={t('Höchstens gleichzeitig')} level list={numbers([0, 1, 2, 3, 4, 6, 8], v.limits.maxConcurrent, auto)} value={v.limits.maxConcurrent} change={(maxConcurrent) => void save({ maxConcurrent })} />
          <Choice n="person" title={t('Pro Person')} level list={numbers([1, 2, 3, 4], v.limits.maxPerUser, String)} value={v.limits.maxPerUser} change={(maxPerUser) => void save({ maxPerUser })} />
          <Choice n="drives" title={t('Mindestens frei')} level list={numbers([1, 2, 5, 10, 20, 50, 100], v.limits.minFreeGb, (n) => `${n} GB`)} value={v.limits.minFreeGb} change={(minFreeGb) => void save({ minFreeGb })} />
          <Cell n="film2" title={t('HEVC ausgeben')} on={v.limits.hevcOutput} onclick={() => void save({ hevcOutput: !v.limits.hevcOutput })} />
        </Cells>
      {/if}
    {/if}
    {#if opt}
      {@const o = opt}
      {@const chosen = o.slowUsers.filter((id) => !people || people.some(([p]) => p === id))}
      {@const done = copyCount(o.versions)}
      <Cells title={t('Kleinere Kopien')}>
        <Cell n="stack" title={t('Nachts vorbereiten')} sub={v.enabled ? undefined : t('Live-Transcoding ist aus')} on={o.enabled && v.enabled} disabled={!v.enabled} onclick={() => void change(() => admin.patchOptimized({ enabled: !o.enabled }))} />
        {#if (o.enabled && v.enabled) || o.versions.length}
          <Cell n="people" title={t('Für wen')} value={people ? forWhom(people, chosen) : undefined} end="menu" disabled={!people} onclick={() => (picking = true)} />
          <Choice n="drives" title={t('Speicherplatz höchstens')} sub={t('{n} von {total}', { n: size(o.usedBytes), total: size(o.capBytes) })} level list={numbers([5, 10, 20, 30, 50], o.capPercent, percent)} value={o.capPercent} change={(capPercent) => void change(() => admin.patchOptimized({ capPercent }))} />
          <Cell n="reload" title={o.runNowUntil ? t('Läuft jetzt') : t('Jetzt starten')} verb={t('Starten')} disabled={!!o.runNowUntil || !chosen.length || !o.enabled || !v.enabled} onclick={() => void change(admin.optimizedRunNow)} />
          <Cell n="film2" title={t('Fertige Kopien')} sub={done.failed ? t('{n} fehlgeschlagen', { n: done.failed }) : undefined} badSub value={done.ready ? `${done.ready} · ${size(done.bytes)}` : t('Keine')} end="go" href={href('convert/copies')} />
        {/if}
      </Cells>
      {#if picking && people}<PickSheet title={t('Für wen')} list={people} {chosen} done={(v) => choose(v, chosen)} />{/if}
    {/if}
    {#if v.playDecisions?.length}
      {@const films = v.playDecisions}
      <Cells title={t('Letzte Filme')}>
        {#each allFilms ? films : films.slice(0, 5) as d, i (i)}<Cell n="playO" title={d.title ?? t('Unbekannter Titel')} sub={decisionLine(d)} value={ran(d)} />{/each}
        {#if films.length > 5}<Cell n="stack" title={allFilms ? t('Weniger zeigen') : t('Alle {n} zeigen', { n: films.length })} onclick={() => (allFilms = !allFilms)} />{/if}
      </Cells>
    {/if}
  {/snippet}
</Wait>
