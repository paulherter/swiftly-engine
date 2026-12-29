<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { admin, type LiveGuide, type LiveOverview, type LiveTuner } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import { cleanUrl } from '#lib/import/seerr';
  import { channelNotes, guideChains, liveError, guideProblem, readError, sourceLabel, sourceProblem, stillReading } from '#lib/livetv-rules';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { openMenu } from '#lib/parts/menu';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';
  import { href } from '#lib/settings/pages';
  import { place } from '#lib/settings/place.svelte';
  import { senders } from '#lib/settings/values';
  import Wait from '#lib/settings/Wait.svelte';
  import { features } from '#lib/state/features.svelte';
  import { keepShown, loading, settle, type Load } from '#lib/state/load';

  let view = $state<Load<LiveOverview>>(loading);
  let adding = $state<'tuner' | 'guide' | null>(null);
  let changing = $state<{ s: Source; tuner: boolean } | null>(null);
  /** the sources that were asked to be read again and have not answered yet */
  let reading = $state<string[]>([]);

  async function load(quiet = false) {
    if (!quiet) view = loading;
    const next = await settle(() => admin.livetv());
    view = quiet ? keepShown(view, next) : next;
    if (view.kind === 'ready') place.values.livetv = senders(view.data.tuners.reduce((n, x) => n + x.channels, 0));
  }
  onMount(() => void load());

  // A source that was just added is read in the background: look again every 3 seconds, at most 20 times.
  let tries = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => {
    clearTimeout(timer);
    if (view.kind === 'ready' && stillReading([...view.data.tuners, ...view.data.guides]) && tries < 20) {
      timer = setTimeout(() => {
        tries += 1;
        void load(true);
      }, 3000);
    }
  });
  onDestroy(() => clearTimeout(timer));

  async function run(work: () => Promise<unknown>): Promise<string | void> {
    try {
      await work();
    } catch (e) {
      return liveError(e);
    }
    tries = 0;
    await load(true);
  }
  const say = (wrong: string | void) => wrong && toast(wrong, 'warn');

  type Source = LiveTuner | LiveGuide;
  let gone = false;
  onDestroy(() => (gone = true));
  function answered(before: Source): boolean {
    const now = view.kind === 'ready' ? [...view.data.tuners, ...view.data.guides].find((x) => x.id === before.id) : undefined;
    return !now || now.lastOk !== before.lastOk || now.lastError !== before.lastError;
  }
  async function read(s: Source, tuner: boolean) {
    reading = [...reading, s.id];
    const wrong = await run(() => (tuner ? admin.livetvRefreshTuner(s.id) : admin.livetvRefreshGuide(s.id)));
    say(wrong);
    // The server only started to read: the row waits until its answer is there, at most 30 seconds.
    for (let i = 0; !wrong && !gone && !answered(s) && i < 10; i++) {
      await new Promise((r) => setTimeout(r, 3000));
      if (!gone) await load(true);
    }
    reading = reading.filter((x) => x !== s.id);
  }
  /** Whether another guide stands in for this one. */
  const below = (s: Source) => view.kind === 'ready' && view.data.guides.some((g) => g.fallbackOf === s.id);
  async function drop(s: Source, tuner: boolean) {
    const text = tuner ? t('Die Sender daraus verschwinden, Favoriten dazu auch.') : below(s) ? t('Das Programm daraus verschwindet, Ersatz-Quellen darunter auch.') : t('Das Programm daraus verschwindet.');
    if (await ask(t('„{name}“ entfernen?', { name: s.name }), t('Entfernen'), { text })) say(await run(() => (tuner ? admin.livetvRemoveTuner(s.id) : admin.livetvRemoveGuide(s.id))));
  }
  const menu = (b: HTMLElement, s: Source, tuner: boolean) =>
    openMenu(b, { title: s.name, rows: [{ n: 'reload', label: t('Neu lesen'), pick: () => void read(s, tuner) }, ...(s.preset ? [] : [{ n: 'pencil' as const, label: t('Ändern'), pick: () => void (changing = { s, tuner }) }, { n: 'trash' as const, label: t('Entfernen'), warn: true, pick: () => void drop(s, tuner) }])] });

  async function add(v: Record<string, string>) {
    const source = cleanUrl(v.source) ?? v.source.trim();
    const wrong = sourceProblem(source, adding === 'guide');
    if (wrong) return wrong;
    const name = v.name.trim();
    return run(() => (adding === 'guide' ? admin.livetvAddGuide({ name, source, ...(v.instead ? { fallbackOf: v.instead } : {}) }) : admin.livetvAddTuner({ name, source })));
  }
  /** Only what is new is sent: the address on the page is a shortened one. */
  async function change({ s, tuner }: { s: Source; tuner: boolean }, v: Record<string, string>) {
    const source = v.source.trim() && (cleanUrl(v.source) ?? v.source.trim());
    const wrong = source && sourceProblem(source, !tuner);
    if (wrong) return wrong;
    const b = { name: v.name.trim(), ...(source ? { source } : {}) };
    return run(() => (tuner ? admin.livetvChangeTuner(s.id, b) : admin.livetvChangeGuide(s.id, b)));
  }
  async function pack(id: string, on: boolean) {
    say(await run(() => admin.livetvPreset(id, on)));
  }
  const guides = (o: LiveOverview) => guideChains(o.guides).flatMap((c) => [c.primary, ...c.fallbacks]);
</script>

{#snippet row(s: Source, tuner: boolean, value: string, empty = '')}
  {@const now = reading.includes(s.id) || stillReading([s])}
  {@const bad = now ? '' : s.lastError ? readError(s.lastError) : empty}
  <Cell n={tuner ? 'drives' : 'cal'} title={s.name} sub={bad || sourceLabel(s.source)} badSub={!!bad} value={now ? t('Wird gelesen …') : bad ? '' : value} aria-haspopup="menu" onclick={(e) => menu(e.currentTarget, s, tuner)}>
    {#snippet tail()}<Sign n="dots" />{/snippet}
  </Cell>
{/snippet}

<Wait {view} again={() => void load()}>
  {#snippet children(o)}
    {@const notes = channelNotes(o.tuners).length}
    <Cells title={t('Sender')}>
      {#each o.tuners as x (x.id)}{@render row(x, true, senders(x.channels) || t('0 Sender'))}{:else}<Cell tone="nix" title={t('Noch keine Sender')} />{/each}
      <Cell n="plus" tone="add" title={t('Sender hinzufügen')} onclick={() => (adding = 'tuner')} />
    </Cells>
    {#if features.on('channel-packs') && o.presets.length}
      <Cells title={t('Fertige Listen')}>
        {#each o.presets as p (p.id)}<Cell n="livetv" title={p.name} sub={senders(p.channels)} on={p.enabled} onclick={() => void pack(p.id, !p.enabled)} />{/each}
      </Cells>
    {/if}
    <Cells title={t('Programmführer')}>
      {#each guides(o) as g (g.id)}{@render row(g, false, g.fallbackOf ? t('Ersatz') : below(g) ? t('Zuerst') : '', guideProblem(g))}{:else}<Cell tone="nix" title={t('Noch kein Programm')} />{/each}
      <Cell n="plus" tone="add" title={t('Programmführer hinzufügen')} onclick={() => (adding = 'guide')} />
    </Cells>
    {#if o.tuners.length}
      <Cells>
        <!-- only the built-in lists are checked -->
        {#if notes}<Cell n="info" title={t('Hinweise zu Sendern')} value={String(notes)} end="go" href={href('livetv/hints')} />
        {:else if o.tuners.some((x) => x.preset)}<Cell n="info" title={t('Hinweise zu Sendern')} value={t('Keine')} end="go" verb="" disabled onclick={() => undefined} />{/if}
        <Cell n="livetv" title={t('Schauen gerade Live TV')} value={String(o.openStreams)} />
      </Cells>
    {/if}
    {#if adding}
      {@const guide = adding === 'guide'}
      <Form
        title={guide ? t('Programmführer hinzufügen') : t('Sender hinzufügen')}
        ok={t('Hinzufügen')}
        fields={[
          { key: 'name', label: t('Name'), max: 120 },
          { key: 'source', label: guide ? t('Adresse des Programms (XMLTV)') : t('Adresse der Senderliste (M3U)'), placeholder: guide ? 'https://example.com/guide.xml' : 'https://example.com/tv.m3u' },
          ...(guide && o.guides.length ? [{ key: 'instead', label: t('Ersatz für'), list: [['', t('Keiner')], ...o.guides.filter((g) => !g.fallbackOf).map((g) => [g.id, g.name])] as [string, string][] }] : [])
        ]}
        save={add}
        close={() => (adding = null)}
      />
    {/if}
    {#if changing}
      {@const c = changing}
      <Form
        title={c.tuner ? t('Senderliste ändern') : t('Programmführer ändern')}
        text={c.tuner ? t('Ohne neue Adresse bleibt die alte. Gleiche Sender behalten ihre Favoriten.') : t('Ohne neue Adresse bleibt die alte.')}
        ok={t('Speichern')}
        said={t('Gespeichert')}
        fields={[
          { key: 'name', label: t('Name'), value: c.s.name, max: 120 },
          { key: 'source', label: t('Neue Adresse'), placeholder: c.s.source, may: true }
        ]}
        save={(v) => change(c, v)}
        close={() => (changing = null)}
      />
    {/if}
  {/snippet}
</Wait>
