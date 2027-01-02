<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type AdminHealth } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { room } from '#lib/settings/storage';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  let view = $state<Load<AdminHealth>>(loading);
  async function load() {
    view = loading;
    view = await settle(() => admin.health());
  }
  onMount(() => void load());
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(h)}
    {@const r = room(h.lights ?? [])}
    <Cells>
      <Cell n="folder" title={t('Freier Platz')} value={r.free || '–'} badValue={r.bad} />
      <Cell n="box" title={t('Datenbank')} value={r.database || '–'} />
      <Cell n="image" title={t('Zwischenspeicher')} value={r.cache || '–'} />
    </Cells>
  {/snippet}
</Wait>
