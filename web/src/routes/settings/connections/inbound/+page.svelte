<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type AdminLibrary, type HookAction, type InboundHook } from '#lib/api/admin';
  import { engineUrl } from '#lib/api/core';
  import { errorText } from '#lib/api/error-text';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';
  import SecretSheet from '#lib/settings/SecretSheet.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { dayTime } from '#lib/settings/when';
  import { settle, loading, type Load } from '#lib/state/load';
  import { withoutShelves } from '#lib/state/shelves';

  let view = $state<Load<InboundHook[]>>(loading);
  let libraries = $state<AdminLibrary[]>([]);
  let adding = $state(false);
  let fresh = $state<{ name: string; url: string } | null>(null);
  async function load() {
    view = loading;
    view = await settle(async () => {
      const [hooks, l] = await Promise.all([admin.inboundHooks(), admin.libraries()]);
      libraries = withoutShelves(l);
      return hooks;
    });
  }
  onMount(() => void load());

  const does = (a: HookAction) =>
    a.type === 'scan_all' ? t('Alle Mediatheken einlesen')
    : a.type === 'scan_library' ? t('„{name}“ einlesen', { name: libraries.find((l) => l.id === a.library)?.name ?? '?' })
    : t('Einen Titel auffrischen');
  async function add(v: Record<string, string>) {
    try {
      const { url } = await admin.inboundCreate(v.name.trim(), v.what ? { type: 'scan_library', library: v.what } : { type: 'scan_all' });
      const list = await admin.inboundHooks();
      view = { kind: 'ready', data: list };
      fresh = { name: v.name.trim(), url: engineUrl(url) };
    } catch (e) {
      return errorText(e);
    }
  }
  async function drop(h: InboundHook) {
    if (!(await ask(t('„{name}“ löschen?', { name: h.name }), t('Löschen')))) return;
    try {
      await admin.inboundDelete(h.id);
      if (view.kind === 'ready') view = { kind: 'ready', data: view.data.filter((x) => x.id !== h.id) };
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(list)}
    <Cells>
      {#each list as h (h.id)}
        <Cell n="link" title={h.name} sub={`${does(h.action)} · ${h.lastUsedAt ? dayTime(h.lastUsedAt) : t('Noch nie benutzt')}`}>
          {#snippet tail()}<button type="button" class="s-b" aria-label={t('{name} löschen', { name: h.name })} onclick={() => void drop(h)}><Sign n="trash" /></button>{/snippet}
        </Cell>
      {:else}<Cell tone="nix" title={t('Noch keine Webhooks')} />{/each}
      <Cell n="plus" tone="add" title={t('Webhook hinzufügen')} onclick={() => (adding = true)} />
    </Cells>
  {/snippet}
</Wait>
{#if adding}<Form title={t('Eingehender Webhook')} ok={t('Hinzufügen')} fields={[{ key: 'name', label: t('Name') }, { key: 'what', label: t('Aktion'), list: [['', t('Alle Mediatheken einlesen')], ...libraries.map((l): [string, string] => [l.id, t('„{name}“ einlesen', { name: l.name })])] }]} save={add} close={() => (adding = false)} />{/if}
{#if fresh}<SecretSheet title={fresh.name} say={t('Die Adresse siehst du nur jetzt.')} secret={fresh.url} close={() => (fresh = null)} />{/if}
