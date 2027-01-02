<script lang="ts">
  // One Radarr or Sonarr: how it is reached, what a new request gets there, and what it is used for. Every change is saved at once.
  import { goto } from '#lib/settings/go';
  import { here } from '#lib/settings/here.svelte';
  import { onMount } from 'svelte';
  import { admin, type ArrInput, type ArrService } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import { arr } from '#lib/settings/arr.svelte';
  import { cleanUrl } from '#lib/import/seerr';
  import { animeNote, arrDetails, bare, bodyOf, firstOr, folderChoices, idChoices, known, namesOf, tagRows, useChoices, useOf, USES } from '#lib/settings/arr-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import DetailRow from '#lib/settings/DetailRow.svelte';
  import Form from '#lib/settings/Form.svelte';
  import { href } from '#lib/settings/pages';
  import PickSheet from '#lib/settings/PickSheet.svelte';
  import { place } from '#lib/settings/place.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { failText } from '#lib/settings/wish';
  import { type Load } from '#lib/state/load';

  const id = here.at?.params.id ?? '';
  const one = $derived(arr.all.find((x) => x.id === id));
  const view = $derived<Load<ArrService>>(arr.view.kind !== 'ready' ? (arr.view as Load<ArrService>) : one ? { kind: 'ready', data: one } : { kind: 'error', message: '', missing: true });
  const probe = $derived(arr.probes[id]);
  const lists = $derived(probe?.lists ?? null);
  const word = $derived(!probe || probe.state === 'later' ? '' : probe.state === 'wait' ? t('Wird geprüft …') : probe.state === 'ok' ? t('Verbunden') : t('Nicht verbunden'));
  let sheet = $state<'way' | 'tags' | null>(null);
  $effect(() => {
    if (one) place.title = one.name;
  });
  onMount(() => {
    if (!one) void arr.load();
    void arr.test(id);
  });

  const set = (x: ArrService, patch: Partial<ArrInput>) => void arr.set(x, patch);
  async function way(x: ArrService, v: Record<string, string>) {
    const url = cleanUrl(v.url);
    if (!url) return t('Die Adresse beginnt mit http:// oder https://.');
    try {
      arr.put(await admin.arrUpdate(x.id, bodyOf(x, { name: v.name.trim(), url, ...(v.key.trim() ? { apiKey: v.key.trim() } : {}) })));
      void arr.test(x.id, true);
    } catch (e) {
      return failText(e);
    }
  }
  async function drop(x: ArrService) {
    if (!(await ask(t('{name} entfernen?', { name: x.name }), t('Entfernen'), { text: t('Titel und Dateien dort bleiben.') }))) return;
    try {
      await admin.arrDelete(x.id);
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      await goto(href('requests'), { replace: true });
      arr.forget(x.id);
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const FROM: [string | null, string][] = [[null, t('Standard')], ['announced', t('Angekündigt')], ['inCinemas', t('Im Kino')], ['released', t('Veröffentlicht')]];
</script>

<Wait {view} again={() => void arr.load()}>
  {#snippet children(x)}
    {@const std = t('Standard')}
    {@const off = !lists}
    {@const langs = lists?.languageProfiles ?? []}
    <Cells number={probe?.state === 'bad' ? probe.number : undefined}>
      <Cell n="link" title={t('Verbindung')} sub={probe?.why ?? bare(x.url)} badSub={probe?.state === 'bad'} value={word} badValue={probe?.state === 'bad'} end="go" verb={t('Ändern')} onclick={() => (sheet = 'way')} />
      <Choice n="requests" title={t('Benutzen für')} list={useChoices(x, arr.all)} value={useOf(x, arr.all)} change={(u) => set(x, USES[u])} />
    </Cells>
    <Cells title={t('Vorgaben')}>
      <Choice n="sliders" title={t('Qualitätsprofil')} list={known(idChoices(lists?.profiles, x.profileId, std), !!lists)} value={firstOr(lists?.profiles.map((p) => p.id), x.profileId)} disabled={off} change={(v) => set(x, { profileId: v })} />
      <Choice n="folder" title={t('Zielordner')} list={known(folderChoices(lists?.rootFolders, x.rootFolder, std), !!lists)} value={firstOr(lists?.rootFolders.map((f) => f.path), x.rootFolder)} disabled={off} change={(v) => set(x, { rootFolder: v })} />
      <Cell n="tag" title={t('Tags')} value={namesOf(tagRows(lists), x.tags ?? [])} end="menu" disabled={!lists?.tags.length} onclick={() => (sheet = 'tags')} />
      <Cell n="person" title={t('Wer angefragt hat, als Tag')} on={x.tagRequests ?? false} onclick={() => set(x, { tagRequests: !(x.tagRequests ?? false) })} />
      {#if x.kind === 'radarr'}
        <Choice n="cal" title={t('Verfügbar ab')} list={FROM} value={x.minimumAvailability ?? null} change={(v) => set(x, { minimumAvailability: v })} />
      {:else}
        {#if langs.length}<Choice n="globe" title={t('Sprachprofil')} list={idChoices(langs, x.languageProfileId, std)} value={x.languageProfileId ?? null} change={(v) => set(x, { languageProfileId: v })} />{/if}
        <Cell n="eye" title={t('Neue Staffeln überwachen')} on={x.monitorNewSeasons ?? true} onclick={() => set(x, { monitorNewSeasons: !(x.monitorNewSeasons ?? true) })} />
        <Cell n="sparkle" title={t('Für Anime')} value={animeNote(x, lists)} end="go" href={href(`requests/${x.id}/anime`)} />
      {/if}
    </Cells>
    {#if x.kind === 'sonarr'}<DetailRow to={`requests/${x.id}`} own={arrDetails(x)} />{/if}
    <Cells><Cell n="trash" tone="kill" title={t('{name} entfernen', { name: x.name })} onclick={() => void drop(x)} /></Cells>

    {#if sheet === 'way'}
      <Form
        title={x.name}
        ok={probe?.state === 'bad' ? t('Nochmal') : t('Speichern')}
        fields={[
          { key: 'name', label: t('Name'), value: x.name, max: 80 },
          { key: 'url', label: t('Adresse'), type: 'url', value: x.url },
          { key: 'key', label: t('API-Schlüssel'), type: 'password', placeholder: '••••••••••••', may: true }
        ]}
        save={(v) => way(x, v)}
        close={() => (sheet = null)}
      />
    {:else if sheet === 'tags'}
      <PickSheet title={t('Tags')} list={tagRows(lists)} chosen={x.tags ?? []} done={(v) => ((sheet = null), v.join() !== (x.tags ?? []).join() && set(x, { tags: v }))} />
    {/if}
  {/snippet}
</Wait>
