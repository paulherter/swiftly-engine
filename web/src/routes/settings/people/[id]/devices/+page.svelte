<script lang="ts">
  import { admin, type PersonDevice } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import { deviceSign } from '#lib/remote-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import { agoText } from '#lib/settings/person-line';
  import { deviceLimits } from '#lib/settings/person-rules';
  import { one } from '#lib/settings/person.svelte';
  import { place } from '#lib/settings/place.svelte';
  $effect(() => void (place.title = t('Geräte')));

  // The server stores its English fallback when a device sent no name.
  const name = (d: PersonDevice) => (d.name.trim() === '' || d.name === 'Unknown device' ? t('Unbekanntes Gerät') : d.name);
  async function leave(d: PersonDevice) {
    if (!d.id || !(await ask(t('{name} abmelden?', { name: name(d) }), t('Abmelden')))) return;
    try {
      await admin.signOutDevice(one.id, d.id);
      if (one.view.kind === 'ready') one.put({ devices: one.view.data.p.devices.filter((x) => x.id !== d.id) });
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

{#if one.view.kind === 'ready'}
  {@const p = one.view.data.p}
  <Cells><Choice n="stack" title={t('Geräte gleichzeitig')} level list={deviceLimits(p.maxActiveSessions)} value={p.maxActiveSessions} change={(n) => void one.set({ maxActiveSessions: n })} /></Cells>
  <Cells>
    {#each p.devices as d, i (d.id ?? i)}
      <Cell n={deviceSign({ deviceName: d.name, app: d.app })} title={name(d)} sub={[d.app, agoText(d.lastSeenAt)].filter(Boolean).join(' · ')}>
        {#snippet tail()}{#if d.id}<button type="button" class="s-b" aria-label={t('{name} abmelden', { name: name(d) })} onclick={() => void leave(d)}><Sign n="out" /></button>{/if}{/snippet}
      </Cell>
    {:else}<Cell tone="nix" title={t('Nirgends angemeldet')} />{/each}
  </Cells>
{/if}
