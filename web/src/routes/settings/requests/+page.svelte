<script lang="ts">
  // Who takes the requests: Swiftly Wish with its connections and rules, a Seerr, or nobody.
  import { goto } from '#lib/settings/go';
  import { onMount } from 'svelte';
  import { admin, type RequestSource, type RequestsSwitch } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import { t } from '#lib/i18n';
  import { cleanUrl } from '#lib/import/seerr';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import { arr } from '#lib/settings/arr.svelte';
  import { lidarr } from '#lib/settings/lidarr.svelte';
  import { bare, namesOf, roleWord } from '#lib/settings/arr-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import DetailRow from '#lib/settings/DetailRow.svelte';
  import Form from '#lib/settings/Form.svelte';
  import { href } from '#lib/settings/pages';
  import PickSheet from '#lib/settings/PickSheet.svelte';
  import { ownStuck } from '#lib/settings/quota';
  import { takenBy } from '#lib/settings/values';
  import Wait from '#lib/settings/Wait.svelte';
  import { changeWhole } from '#lib/settings/whole';
  import { AUTO_BITS, autoWord, failText, hasBits, missingNote, seerrProblem, sourceName, type MissingNote } from '#lib/settings/wish';
  import { features } from '#lib/state/features.svelte';
  import { musicFlag } from '#lib/state/music.svelte';
  import { loading, settle, type Load } from '#lib/state/load';
  import { requestsFlag } from '#lib/state/requests.svelte';

  type Kind = 'radarr' | 'sonarr' | 'lidarr';
  const NAMES: Record<Kind, string> = { radarr: 'Radarr', sonarr: 'Sonarr', lidarr: 'Lidarr' };
  type Rules = { auto: string; seasons: boolean; specials: boolean; stuck: number; blocked: number };
  let view = $state<Load<RequestsSwitch>>(loading);
  let rules = $state<Load<Rules>>(loading);
  let seerr = $state<string | null>(null);
  let sheet = $state<'arr' | 'seerr' | 'series' | null>(null);
  /** What the sheet for a new connection starts with. */
  let first = $state<Kind>('radarr');
  const failed = () => toast(t('Das hat nicht geklappt'), 'warn');

  async function loadRules() {
    rules = loading;
    void arr.load().then(() => arr.all.forEach((x) => void arr.test(x.id)));
    rules = await settle(async () => {
      const [auto, o, stuck, block, base] = await Promise.all([admin.wishAuto(), admin.wishOptions(), admin.wishStuck(), admin.wishBlocklist(), admin.wishRights().catch(() => null)]);
      return {
        auto: autoWord(auto, !!base && hasBits(base.perm, AUTO_BITS)),
        seasons: o.partialSeasons,
        specials: o.specials,
        stuck,
        blocked: block.length
      };
    });
  }
  function show(next: RequestsSwitch) {
    const before = view.kind === 'ready' ? view.data.source : null;
    view = { kind: 'ready', data: next };
    takenBy(next.source);
    requestsFlag.set(next.requestsEnabled);
    if (next.source === 'builtin' && before !== 'builtin') void loadRules();
    // Lidarr brings the music, whoever takes the requests for films.
    if (next.source !== 'off') void lidarr.load().then(() => lidarr.test());
    if (next.source === 'seerr') void v1.seerrRead().then((r) => (seerr = r.url), () => undefined);
  }
  async function load() {
    view = loading;
    const next = await settle(() => admin.requests());
    if (next.kind === 'ready') show(next.data);
    else view = next;
  }
  onMount(() => void load());

  async function pick(source: RequestSource) {
    if (view.kind !== 'ready') return;
    const was = view.data;
    view = { kind: 'ready', data: { ...was, source } };
    try {
      const next = await admin.patchRequests(source);
      view = { kind: 'ready', data: was };
      show(next);
    } catch {
      view = { kind: 'ready', data: was };
      // Without a Seerr that answers the server keeps the old choice: ask for one.
      if (source === 'seerr') sheet = 'seerr';
      else failed();
    }
  }
  async function saveSeerr(v: Record<string, string>) {
    const url = cleanUrl(v.url);
    if (!url) return t('Die Adresse beginnt mit http:// oder https://.');
    try {
      const r = await v1.seerrTest(url, v.key.trim());
      if (!r.ok) return seerrProblem(r.reason ?? null);
      await v1.seerrSave(url, v.key.trim());
    } catch (e) {
      return failText(e);
    }
    seerr = url;
    // Where the server can use it at once, the choice follows.
    const next = await admin.patchRequests('seerr').catch(() => null);
    if (next) show(next);
  }
  function connect(kind: Kind = 'radarr') {
    first = kind;
    sheet = 'arr';
  }
  /** There is one Lidarr. */
  const kinds = $derived((Object.keys(NAMES) as Kind[]).filter((k) => k !== 'lidarr' || !lidarr.one).map((k): [string, string] => [k, NAMES[k]]));
  const notes = (by: RequestsSwitch) => (by.missing ?? []).map(missingNote).filter((x): x is MissingNote => !!x);

  async function addArr(v: Record<string, string>) {
    const url = cleanUrl(v.url);
    if (!url) return t('Die Adresse beginnt mit http:// oder https://.');
    if (v.kind === 'lidarr') {
      const wrong = await lidarr.connect(url, v.key.trim());
      if (wrong) return wrong;
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      return void goto(href('requests/lidarr'));
    }
    const kind = v.kind === 'sonarr' ? 'sonarr' : 'radarr';
    try {
      const x = await admin.arrSave({ kind, name: v.name.trim() || NAMES[kind], url, apiKey: v.key.trim() });
      arr.put(x);
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      void goto(href(`requests/${x.id}`));
    } catch (e) {
      return failText(e);
    }
  }
  /** It shows at once and goes back when the server refuses. */
  async function put(part: Partial<Rules>, send: (r: Rules) => Promise<unknown>) {
    if (rules.kind !== 'ready') return;
    const was = rules.data;
    rules = { kind: 'ready', data: { ...was, ...part } };
    try {
      await send({ ...was, ...part });
    } catch {
      rules = { kind: 'ready', data: was };
      failed();
    }
  }
  const SERIES = (): [string, string][] => [['seasons', t('Einzelne Staffeln')], ['specials', t('Specials')]];
  const seriesOf = (r: Rules) => [...(r.seasons ? ['seasons'] : []), ...(r.specials ? ['specials'] : [])];
  const option = (part: Partial<Rules>) => put(part, () => changeWhole(admin.wishOptions, (now) => admin.wishSetOptions({ partialSeasons: part.seasons ?? now.partialSeasons, specials: part.specials ?? now.specials })));
</script>

{#snippet music()}
  {#if lidarr.one}
    {@const x = lidarr.one}
    {@const bad = lidarr.probe?.state === 'bad'}
    <Cell n="music" title="Lidarr" sub={bad ? t('Nicht verbunden') : bare(x.url)} badSub={bad} value={bad ? '' : x.enabled ? t('Musik') : t('Aus')} end="go" href={href('requests/lidarr')} />
  {/if}
{/snippet}
{#snippet fetchers()}
  {#if features.musicFetch && musicFlag.available}<Cells><Cell n="music" title={t('Soulseek und Usenet')} end="go" href={href('requests/music')} /></Cells>{/if}
{/snippet}
<Wait {view} again={() => void load()}>
  {#snippet children(by)}
    <Cells>
      <Choice n="requests" title={t('Anfragen über')} list={by.sources.map((s): [RequestSource, string] => [s.id, sourceName(s.id)])} value={by.source} change={(s) => void pick(s)} />
    </Cells>
    {#if notes(by).length}
      <Cells>
        {#each notes(by) as x (x.title)}
          <Cell n="warnO" title={x.title} sub={x.sub} badSub={x.off} end="go" href={x.to === 'tmdb' ? href('connections/tmdb') : undefined} verb={t('Verbinden')} onclick={() => (x.to === 'seerr' ? (sheet = 'seerr') : connect(x.kind))} />
        {/each}
      </Cells>
    {/if}
    {#if by.source === 'seerr'}
      <Cells title={t('Seerr')}>
        <Cell n="link" title={t('Verbindung')} sub={seerr ? bare(seerr) : undefined} end="go" verb={t('Ändern')} onclick={() => (sheet = 'seerr')} />
      </Cells>
      <Cells title={t('Musik')}>
        {@render music()}
        {#if lidarr.view.kind === 'ready' && !lidarr.one}<Cell n="plus" tone="add" title={t('Lidarr verbinden')} onclick={() => connect('lidarr')} />{/if}
        {#if lidarr.one?.enabled}<Cell n="gauge" title={t('Limits')} end="go" href={href('requests/limits')} />{/if}
      </Cells>
      {@render fetchers()}
    {:else if by.source === 'builtin'}
      <Cells title={t('Radarr, Sonarr und Lidarr')}>
        {#each arr.all as x (x.id)}
          {@const bad = arr.probes[x.id]?.state === 'bad'}
          <Cell n="drives" title={x.name} sub={bad ? t('Nicht verbunden') : bare(x.url)} badSub={bad} value={bad ? '' : roleWord(x)} end="go" href={href(`requests/${x.id}`)} />
        {:else}
          {#if arr.view.kind === 'ready'}{#if !lidarr.one}<Cell tone="nix" title={t('Noch nichts verbunden')} />{/if}
          {:else if arr.view.kind !== 'loading'}<Cell tone="nix" title={t('Hat nicht geklappt')} />{/if}
        {/each}
        {@render music()}
        <Cell n="plus" tone="add" title={t('Hinzufügen')} onclick={() => connect()} />
      </Cells>
      {@render fetchers()}
      <Wait view={rules} again={() => void loadRules()}>
        {#snippet children(r)}
          <Cells>
            <Cell n="check" title={t('Freigabe und Limits')} value={r.auto} end="go" href={href('requests/limits')} />
            <Cell n="series" title={t('Bei Serien erlaubt')} value={namesOf(SERIES(), seriesOf(r))} end="menu" onclick={() => (sheet = 'series')} />
            {#if features.on('wish-overrides')}<Cell n="sliders" title={t('Sonderregeln')} end="go" href={href('requests/rules')} />{/if}
            <Cell n="block" title={t('Gesperrte Titel')} value={r.blocked ? String(r.blocked) : t('Keine')} end="go" href={href('requests/blocked')} />
          </Cells>
          <DetailRow to="requests" own={[ownStuck(r.stuck)]} />
          {#if sheet === 'series'}<PickSheet title={t('Bei Serien erlaubt')} list={SERIES()} chosen={seriesOf(r)} done={(v) => ((sheet = null), v.length !== seriesOf(r).length || v.some((x) => !seriesOf(r).includes(x)) ? void option({ seasons: v.includes('seasons'), specials: v.includes('specials') }) : undefined)} />{/if}
        {/snippet}
      </Wait>
    {/if}
  {/snippet}
</Wait>
{#if sheet === 'arr'}
  <Form
    title={t('Hinzufügen')}
    ok={t('Hinzufügen')}
    fields={[
      { key: 'kind', label: t('Programm|Software'), list: kinds, value: first },
      { key: 'name', label: t('Name'), placeholder: 'Radarr 4K', max: 80, may: true },
      { key: 'url', label: t('Adresse'), type: 'url', placeholder: 'http://192.0.2.20:7878' },
      { key: 'key', label: t('API-Schlüssel'), type: 'password' }
    ]}
    save={addArr}
    close={() => (sheet = null)}
  />
{:else if sheet === 'seerr'}
  <Form
    title={t('Seerr')}
    ok={t('Speichern')}
    said={t('Gespeichert')}
    fields={[
      { key: 'url', label: t('Adresse'), type: 'url', placeholder: 'http://192.0.2.20:5055', value: seerr ?? '' },
      { key: 'key', label: t('API-Schlüssel'), type: 'password' }
    ]}
    save={saveSeerr}
    close={() => (sheet = null)}
  />
{/if}
