<script lang="ts">
  // Addresses other programs call to have the libraries read.
  import { onMount } from 'svelte';
  import { admin, type AdminLibrary, type HookAction, type InboundHook } from '../api/admin';
  import { engineUrl } from '../api/core';
  import { errorText } from '../api/error-text';
  import { t } from '../i18n';
  import { ask } from '../parts/ask';
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import Sign from '../parts/Sign.svelte';
  import { toast } from '../parts/toast';
  import Form from './Form.svelte';
  import SecretSheet from './SecretSheet.svelte';
  import Wait from './Wait.svelte';
  import { dayTime } from './when';
  import { settle, loading, type Load } from '../state/load';
  import { withoutShelves } from '../state/shelves';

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
    <Cells title={t('Swiftly hört zu')}>
      {#each list as h (h.id)}
        <Cell n="link" title={h.name} sub={`${does(h.action)} · ${h.lastUsedAt ? dayTime(h.lastUsedAt) : t('Noch nie benutzt')}`}>
          {#snippet tail()}<button type="button" class="s-b" aria-label={t('{name} löschen', { name: h.name })} onclick={() => void drop(h)}><Sign n="trash" /></button>{/snippet}
        </Cell>
      {:else}<Cell tone="nix" title={t('Noch keine Adressen')} />{/each}
      <Cell n="plus" tone="add" title={t('Adresse anlegen')} verb={t('Anlegen')} onclick={() => (adding = true)} />
    </Cells>
  {/snippet}
</Wait>
{#if adding}<Form title={t('Adresse anlegen')} ok={t('Anlegen')} fields={[{ key: 'name', label: t('Name') }, { key: 'what', label: t('Aktion'), list: [['', t('Alle Mediatheken einlesen')], ...libraries.map((l): [string, string] => [l.id, t('„{name}“ einlesen', { name: l.name })])] }]} save={add} close={() => (adding = false)} />{/if}
{#if fresh}<SecretSheet title={fresh.name} say={t('Die Adresse siehst du nur jetzt.')} secret={fresh.url} close={() => (fresh = null)} />{/if}
