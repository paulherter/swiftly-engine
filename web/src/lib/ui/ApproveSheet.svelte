<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, v1 } from '../api/client';
  import type { ArrOption } from '../api/requests';
  import type { DiscoverDetail, RequestRow } from '../api/types';
  import { t } from '../i18n';
  import { openMenu } from '../parts/menu';
  import Row from '../parts/Row.svelte';
  import Sheet from '../parts/Sheet.svelte';
  import { approveBody, kindWord, seasonPicks, serversFor, standardWords, wholeOnly, type SeasonPick } from '../requests';
  import PickRow from './PickRow.svelte';
  import SeasonRows from './SeasonRows.svelte';

  // "Freigeben mit …": a manager approves a waiting request and chooses server, quality, folder, tags (and the seasons of a
  // series) in the same call. What stays on "Standard" is left to the server. `done` gets the saved request.
  let { request, detail, done, close }: { request: RequestRow; detail?: DiscoverDetail; done: (row: RequestRow) => void; close: () => void } = $props();
  const own = new Set(request.seasons.map((s) => s.season));
  let servers = $state<ArrOption[]>([]);
  let loaded = $state(false);
  let list = $state<SeasonPick[]>([]);
  let picked = $state<number[]>([...own]);
  let server = $state<string | null>(null);
  let profile = $state<number | null>(null);
  let root = $state<string | null>(null);
  let language = $state<number | null>(null);
  let tags = $state<number[]>([]);
  let sending = $state(false);
  let problem = $state('');
  const svc = $derived(servers.find((s) => s.id === server) ?? null);

  onMount(() => {
    if (request.kind === 'tv') {
      Promise.resolve(detail ?? v1.discoverDetail('tv', request.tmdbId)).then(
        (d) => (list = wholeOnly(d) ? [] : seasonPicks(d).map((s) => (own.has(s.number) && s.mark === 'asked' ? { ...s, mark: '' as const } : s))),
        () => (list = request.seasons.map((s) => ({ number: s.season, episodes: s.episodes, have: 0, mark: '' })))
      );
    }
    v1.arrOptions({ request: request.id })
      .then((all) => {
        servers = serversFor(request, all);
        server = (servers.find((s) => s.target) ?? servers[0])?.id ?? null;
      }, () => {})
      .finally(() => (loaded = true));
  });
  // Another server has other lists: the old choices no longer apply.
  function pickServer(id: string | null) {
    server = id;
    profile = root = language = null;
    tags = [];
  }
  // What this request gets at the chosen server; another server says another.
  const usual = $derived(standardWords(svc));
  const flipTag = (n: number) => (tags = tags.includes(n) ? tags.filter((x) => x !== n) : [...tags, n]);
  const ready = $derived(loaded && !sending && (request.kind === 'movie' || list.length === 0 || picked.length > 0));

  async function send() {
    if (!ready) return;
    sending = true;
    problem = '';
    try {
      done(await v1.approve(request.id, approveBody(request, { server, profile, root, tags, seasons: list.length > 0 ? picked : [], languageProfile: language })));
      close();
    } catch (e) {
      const code = e instanceof ApiError ? e.code || e.kind : '';
      problem = code === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : code === 'invalid_request' ? t('Eine Auswahl passt nicht mehr zum Server. Öffne das Fenster neu.') : t('Das hat nicht geklappt. Versuch es noch mal.');
      sending = false;
    }
  }
</script>

<Sheet title={t('Freigeben mit …')} {close}>
  {#if !loaded}
    <div class="wait" aria-busy="true"><span class="s-sk s-c"></span><span class="s-sk s-c"></span><span class="s-sk s-c"></span></div>
  {:else}
    {#if request.is4k}<p class="s-say">{request.title} · {kindWord(request)}</p>{/if}
    <SeasonRows {list} bind:picked />
    {#if servers.length === 0}<p class="s-say">{t('Radarr und Sonarr antworten gerade nicht. Du kannst trotzdem freigeben, der Server nimmt seine Standardwerte.')}</p>{:else}<PickRow title={t('Server')} value={server} list={servers.map((s): [string, string] => [s.id, s.name])} change={pickServer} />{/if}
    {#if svc?.profiles.length}<PickRow title={t('Qualitätsprofil')} value={profile} list={[[null, usual.profile], ...svc.profiles.map((p): [number, string] => [p.id, p.name])]} change={(v) => (profile = v)} />{/if}
    {#if svc?.rootFolders.length}<PickRow title={t('Zielordner')} value={root} list={[[null, usual.root], ...svc.rootFolders.map((r): [string, string] => [r.path, r.path])]} change={(v) => (root = v)} />{/if}
    {#if svc?.languageProfiles.length}<PickRow title={t('Sprachprofil')} value={language} list={[[null, usual.language], ...svc.languageProfiles.map((p): [number, string] => [p.id, p.name])]} change={(v) => (language = v)} />{/if}
    {#if svc?.tags.length}
      {@const all = svc.tags}
      <Row kind="choice" title={t('Tags')} value={all.filter((g) => tags.includes(g.id)).map((g) => g.name).join(', ') || t('Keine')} aria-haspopup="menu" onclick={(e) => openMenu(e.currentTarget, { title: t('Tags'), rows: all.map((g) => ({ label: g.name, on: tags.includes(g.id), pick: () => flipTag(g.id) })) })} />
    {/if}
    {#if problem}<p class="s-say bad" role="alert">{problem}</p>{/if}
  {/if}
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="button" aria-busy={sending} disabled={!ready} onclick={send}>{t('Freigeben')}</button>
  {/snippet}
</Sheet>

<style>
  .wait {
    display: grid;
    gap: var(--p-12);
    padding: var(--p-4) var(--p-20) var(--p-20);
  }

  .wait span {
    height: var(--p-32);
  }

  .bad {
    color: var(--color-status-error);
  }
</style>
