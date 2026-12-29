<script lang="ts">
  import { onMount } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { admin, type HardwareView, type NowJob, type OptimizedView, type TranscodingPatch, type TranscodingView } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import { percent, size } from '#lib/format';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import Choice from '#lib/settings/Choice.svelte';
  import { cardProblem, codecs, numbers } from '#lib/settings/convert-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { features } from '#lib/state/features.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<TranscodingView>>(loading);
  let hw = $state<HardwareView | null>(null);
  let opt = $state<OptimizedView | null>(null);
  let tested = $state(false);
  const titles = new SvelteMap<string, string>();
  const no = () => toast(t('Das hat nicht geklappt'), 'warn');

  let saving = 0;
  async function load(quiet = false) {
    if (!quiet) view = loading;
    const from = saving;
    const next = await settle(() => admin.transcoding());
    // An answer from before a change must not turn the switch back.
    if (from === saving && (!quiet || next.kind === 'ready')) view = next;
    hw = await admin.hardware().catch(() => hw);
    // Pre-made copies are a hidden feature: no call while the server hides them.
    if (!features.ready) await features.refresh();
    if (features.on('optimized-versions')) opt = await admin.optimized().catch(() => opt);
    for (const v of opt?.versions ?? []) if (!titles.has(v.itemId)) void v1.item(v.itemId).then((i) => titles.set(v.itemId, i.title), () => undefined);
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
  async function drop(fileId: string) {
    try {
      await admin.optimizedDelete(fileId);
      if (opt) opt = { ...opt, versions: opt.versions.filter((v) => v.fileId !== fileId) };
    } catch {
      no();
    }
  }
  const yes = (on: boolean) => (on ? t('Ja') : t('Nein'));
  const auto = (n: number) => (n === 0 ? t('Automatisch') : String(n));
  const job = (j: NowJob) => [j.user, t('{n} Min.', { n: Math.max(1, Math.round(j.runningSecs / 60)) })].join(' · ');
  const steps = (l: number[] | number) => (Array.isArray(l) ? l.length : l);
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(v)}
    <Cells><Cell n="sync" title={t('Video umwandeln')} sub={v.available ? (!v.enabled && v.hint ? t('Gerade wollte ein Gerät umwandeln.') : undefined) : t('Auf dem Server fehlt ffmpeg.')} badSub on={v.enabled} onclick={() => void save({ enabled: !v.enabled })} /></Cells>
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
      <Cells title={t('Wird gerade umgewandelt')}>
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
    {#if opt && features.on('optimized-versions')}
      {@const o = opt}
      <Cells title={t('Optimierte Versionen')}>
        <Cell n="stack" title={t('Nachts vorbereiten')} on={o.enabled} onclick={() => void change(() => admin.patchOptimized({ enabled: !o.enabled }))} />
        {#if o.enabled}
          <Choice n="drives" title={t('Höchstens vom freien Platz')} level list={numbers([5, 10, 20, 30, 50], o.capPercent, percent)} value={o.capPercent} change={(capPercent) => void change(() => admin.patchOptimized({ capPercent }))} />
          <Cell n="gauge" title={t('Belegt')} value={t('{n} von {total}', { n: size(o.usedBytes), total: size(o.capBytes) })} />
          <Cell n="reload" title={o.runNowUntil ? t('Läuft jetzt') : t('Jetzt ausführen')} verb={t('Ausführen')} disabled={!!o.runNowUntil} onclick={() => void change(admin.optimizedRunNow)} />
        {/if}
        {#each o.versions as x (x.fileId)}
          <Cell n="film2" title={titles.get(x.itemId) ?? t('Film')} sub={x.state === 'failed' ? (x.error ?? t('Fehlgeschlagen')) : t('{n} Stufen · {size}', { n: steps(x.levels), size: size(x.bytes) })} badSub={x.state === 'failed'}>
            {#snippet tail()}<button type="button" class="s-b" aria-label={t('{name} löschen', { name: titles.get(x.itemId) ?? t('Film') })} onclick={() => void drop(x.fileId)}><Sign n="close" /></button>{/snippet}
          </Cell>
        {/each}
      </Cells>
    {/if}
  {/snippet}
</Wait>
