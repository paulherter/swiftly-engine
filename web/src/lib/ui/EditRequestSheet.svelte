<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, v1 } from '../api/client';
  import type { ArrOption } from '../api/requests';
  import type { DiscoverDetail, RequestRow } from '../api/types';
  import { t } from '../i18n';
  import Sheet from '../parts/Sheet.svelte';
  import { editBody, seasonPicks, serversFor, standardWords, wholeOnly, type SeasonPick } from '../requests';
  import PickRow from './PickRow.svelte';
  import SeasonRows from './SeasonRows.svelte';

  // A waiting request changed: its seasons, and for a manager quality and folder. `done` gets the saved request.
  let { request, detail, done, close }: { request: RequestRow; detail?: DiscoverDetail; done: (row: RequestRow) => void; close: () => void } = $props();
  const own = new Set(request.seasons.map((s) => s.season));
  let list = $state<SeasonPick[]>([]);
  const whole = wholeOnly(detail);
  let picked = $state<number[]>([...own]);
  let service = $state<ArrOption | null>(null);
  let profileId = $state<number | null>(request.profileId ?? null);
  let rootFolder = $state<string | null>(request.rootFolder ?? null);
  let sending = $state(false);
  let problem = $state('');

  // The choices come from the catalogue and from Radarr/Sonarr (managers only). What is out of reach stays away; the rest can be saved.
  onMount(() => {
    if (request.kind === 'tv' && !whole) {
      const bare = request.seasons.map((s): SeasonPick => ({ number: s.season, episodes: s.episodes, have: 0, mark: '' }));
      Promise.resolve(detail ?? v1.discoverDetail('tv', request.tmdbId)).then(
        // What this request itself asks for can be taken out again.
        (d) => (list = seasonPicks(d).map((s) => (own.has(s.number) && s.mark === 'asked' ? { ...s, mark: '' as const } : s))),
        () => (list = bare)
      );
    }
    v1.arrOptions({ request: request.id }).then((all) => {
      const fit = serversFor(request, all);
      service = fit.find((s) => s.target) ?? fit[0] ?? null;
    }, () => {});
  });
  // Only the server it goes to can say what it gets; when that one does not answer, the lists of another stand in without a name.
  const usual = $derived(standardWords(service?.target ? service : null));
  const body = $derived(editBody(request, { seasons: picked, profileId, rootFolder }));
  const ready = $derived(!sending && !!body && (request.kind === 'movie' || picked.length > 0));

  async function save() {
    if (!ready || !body) return;
    sending = true;
    problem = '';
    try {
      done(await v1.editRequest(request.id, body));
      close();
    } catch (e) {
      const code = e instanceof ApiError ? e.code || e.kind : '';
      problem = code === 'conflict' ? t('Die Anfrage wurde schon bearbeitet. Lade die Seite neu.') : code === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : t('Das hat nicht geklappt. Versuch es noch mal.');
      sending = false;
    }
  }
</script>

<Sheet title={request.kind === 'tv' && !whole ? t('Welche Staffeln?') : t('Anfrage bearbeiten')} {close}>
  <SeasonRows {list} bind:picked />
  {#if service?.profiles.length}<PickRow title={t('Qualität')} value={profileId} list={[...(request.profileId == null ? [[null, usual.profile] as [null, string]] : []), ...service.profiles.map((p): [number, string] => [p.id, p.name])]} change={(v) => (profileId = v)} />{/if}
  {#if service?.rootFolders.length}<PickRow title={t('Ordner')} value={rootFolder} list={[...(request.rootFolder == null ? [[null, usual.root] as [null, string]] : []), ...service.rootFolders.map((r): [string, string] => [r.path, r.path])]} change={(v) => (rootFolder = v)} />{/if}
  {#if problem}<p class="s-say bad" role="alert">{problem}</p>{/if}
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="button" aria-busy={sending} disabled={!ready} onclick={save}>{t('Sichern')}</button>
  {/snippet}
</Sheet>

<style>
  .bad {
    color: var(--color-status-error);
  }
</style>
