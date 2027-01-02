<script lang="ts">
  // The values of Soulseek and Usenet that the server takes by itself.
  import { onMount } from 'svelte';
  import { admin, type SlskdView, type UsenetView } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import AllAuto from '#lib/settings/AllAuto.svelte';
  import Choice from '#lib/settings/Choice.svelte';
  import { detailList } from '#lib/settings/detail-rules';
  import { ownSpeed, ownTries, slskdBody, SLOWEST, speedWord, TRIES, triesWord, usenetBody } from '#lib/settings/music-sources';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  type Data = { slskd: SlskdView | null; usenet: UsenetView | null };
  let view = $state<Load<Data>>(loading);
  async function load() {
    view = loading;
    view = await settle(async () => {
      const [slskd, usenet] = await Promise.all([admin.slskd(), admin.usenet()]);
      return { slskd, usenet };
    });
  }
  onMount(() => void load());
  async function save(d: Data, minSpeedKib: number | undefined, afterTries: number | undefined) {
    const { slskd, usenet } = d;
    try {
      if (slskd && minSpeedKib !== undefined) d = { ...d, slskd: await admin.slskdSave(slskdBody(slskd, { minSpeedKib })) };
      if (usenet && afterTries !== undefined) d = { ...d, usenet: await admin.usenetSave(usenetBody(usenet, { afterTries })) };
    } catch (e) {
      toast(errorText(e), 'warn');
    }
    view = { kind: 'ready', data: d };
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    {@const both = !!d.slskd && !!d.usenet}
    <Cells>
      {#if d.slskd}<Choice n="gauge" title={t('Langsame Downloads meiden')} list={detailList(SLOWEST, [50, 100, 250, 500], ownSpeed(d.slskd), speedWord)} value={ownSpeed(d.slskd)} change={(v) => void save(d, v ?? SLOWEST, undefined)} />{/if}
      {#if both}<Choice n="hist" title={t('Soulseek-Versuche vor Usenet')} list={detailList(TRIES, [1, 2, 5, 10], ownTries(d.usenet), triesWord)} value={ownTries(d.usenet)} change={(v) => void save(d, undefined, v ?? TRIES)} />{/if}
      {#if !d.slskd}<Cell tone="nix" title={t('Hier gibt es nichts einzustellen')} />{/if}
    </Cells>
    <AllAuto own={[ownSpeed(d.slskd), both ? ownTries(d.usenet) : null]} back={() => void save(d, ownSpeed(d.slskd) === null ? undefined : SLOWEST, both && ownTries(d.usenet) !== null ? TRIES : undefined)} />
  {/snippet}
</Wait>
