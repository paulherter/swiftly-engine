<script lang="ts">
  // What a Sonarr takes for anime in place of its own choices.
  import { onMount } from 'svelte';
  import type { ArrInput, ArrService } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { arr } from '#lib/settings/arr.svelte';
  import { folderChoices, idChoices, namesOf, tagRows } from '#lib/settings/arr-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import { here } from '#lib/settings/here.svelte';
  import PickSheet from '#lib/settings/PickSheet.svelte';
  import { place } from '#lib/settings/place.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { type Load } from '#lib/state/load';

  const id = here.at?.params.id ?? '';
  const one = $derived(arr.all.find((x) => x.id === id));
  const view = $derived<Load<ArrService>>(arr.view.kind !== 'ready' ? (arr.view as Load<ArrService>) : one ? { kind: 'ready', data: one } : { kind: 'error', message: '', missing: true });
  const lists = $derived(arr.probes[id]?.lists ?? null);
  let tags = $state(false);
  $effect(() => void (place.title = t('Für Anime')));
  onMount(() => {
    if (!one) void arr.load();
    void arr.test(id);
  });
  const set = (x: ArrService, patch: Partial<ArrInput>) => void arr.set(x, patch);
</script>

<Wait {view} again={() => void arr.load()}>
  {#snippet children(x)}
    {@const same = t('Wie sonst')}
    {@const langs = lists?.languageProfiles ?? []}
    <Cells>
      <Choice n="sliders" title={t('Qualitätsprofil')} list={idChoices(lists?.profiles, x.animeProfileId, same)} value={x.animeProfileId ?? null} disabled={!lists} change={(v) => set(x, { animeProfileId: v })} />
      {#if langs.length}<Choice n="globe" title={t('Sprachprofil')} list={idChoices(langs, x.animeLanguageProfileId, same)} value={x.animeLanguageProfileId ?? null} change={(v) => set(x, { animeLanguageProfileId: v })} />{/if}
      <Choice n="folder" title={t('Zielordner')} list={folderChoices(lists?.rootFolders, x.animeRootFolder, same)} value={x.animeRootFolder ?? null} disabled={!lists} change={(v) => set(x, { animeRootFolder: v })} />
      <Cell n="tag" title={t('Tags')} value={namesOf(tagRows(lists), x.animeTags ?? [])} end="menu" disabled={!lists?.tags.length} onclick={() => (tags = true)} />
    </Cells>
    {#if tags}<PickSheet title={t('Tags')} list={tagRows(lists)} chosen={x.animeTags ?? []} done={(v) => ((tags = false), v.join() !== (x.animeTags ?? []).join() && set(x, { animeTags: v }))} />{/if}
  {/snippet}
</Wait>
