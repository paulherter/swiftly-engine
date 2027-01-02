<script lang="ts">
  // The values of one library that the server takes by itself.
  import { onMount } from 'svelte';
  import { v1 } from '#lib/api/client';
  import type { LibraryOptions, LibraryOptionsPatch } from '#lib/api/identify';
  import { t } from '#lib/i18n';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import AllAuto from '#lib/settings/AllAuto.svelte';
  import Choice from '#lib/settings/Choice.svelte';
  import { byItself } from '#lib/settings/detail-rules';
  import { here } from '#lib/settings/here.svelte';
  import { infoChoices, libraryDetails } from '#lib/settings/library-rules';
  import { place } from '#lib/settings/place.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  const id = here.at?.params.id ?? '';
  let view = $state<Load<LibraryOptions>>(loading);
  async function load() {
    view = loading;
    view = await settle(() => v1.libraryOptions(id));
  }
  $effect(() => void (place.title = t('Genauer einstellen')));
  onMount(() => void load());
  async function save(patch: LibraryOptionsPatch) {
    if (view.kind !== 'ready') return;
    const was = view.data;
    view = { kind: 'ready', data: { ...was, ...patch } };
    try {
      view = { kind: 'ready', data: { ...view.data, ...(await v1.setLibraryOptions(id, patch)) } };
    } catch {
      view = { kind: 'ready', data: was };
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(o)}
    {@const lands = infoChoices('region', o.country).slice(1)}
    <!-- design: allow a fact: what is there already stays -->
    <Cells foot={o.country ? t('Gilt für alles, was ab jetzt gelesen wird.') : undefined}>
      <Choice n="eye" title={t('Neue Dateien sofort einlesen')} list={[[true, byItself(t('Ein'))], [false, t('Aus')]]} value={o.watch} change={(watch) => void save({ watch })} />
      <Choice n="globe" title={t('Land für Infos')} list={[['', byItself(t('wie alle'))], ...lands]} value={o.country ?? ''} change={(country) => void save({ country })} />
    </Cells>
    <AllAuto own={libraryDetails(o)} back={() => void save({ watch: true, country: '' })} />
  {/snippet}
</Wait>
