<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type ApiKeyRow } from '#lib/api/admin';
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

  let view = $state<Load<ApiKeyRow[]>>(loading);
  let adding = $state(false);
  let fresh = $state<{ name: string; key: string } | null>(null);
  async function load() {
    view = loading;
    view = await settle(() => admin.apiKeys());
  }
  onMount(() => void load());

  async function add(v: Record<string, string>) {
    try {
      const { key, ...row } = await admin.apiKeyCreate(v.name.trim());
      if (view.kind === 'ready') view = { kind: 'ready', data: [...view.data, { ...row, lastUsedAt: row.lastUsedAt ?? null }] };
      fresh = { name: row.name, key };
    } catch (e) {
      return errorText(e);
    }
  }
  async function drop(k: ApiKeyRow) {
    if (!(await ask(t('„{name}“ widerrufen?', { name: k.name }), t('Widerrufen'), { text: t('Das Programm kommt dann nicht mehr auf den Server.') }))) return;
    try {
      await admin.apiKeyDelete(k.id);
      if (view.kind === 'ready') view = { kind: 'ready', data: view.data.filter((x) => x.id !== k.id) };
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(list)}
    <Cells>
      {#each list as k (k.id)}
        <Cell n="key" title={k.name} sub={k.lastUsedAt ? t('Zuletzt benutzt: {when}', { when: dayTime(k.lastUsedAt) }) : t('Noch nie benutzt')}>
          {#snippet tail()}<button type="button" class="s-b" aria-label={t('{name} widerrufen', { name: k.name })} onclick={() => void drop(k)}><Sign n="trash" /></button>{/snippet}
        </Cell>
      {:else}<Cell tone="nix" title={t('Noch keine Schlüssel')} />{/each}
      <Cell n="plus" tone="add" title={t('Schlüssel anlegen')} verb={t('Anlegen')} onclick={() => (adding = true)} />
    </Cells>
  {/snippet}
</Wait>
{#if adding}<Form title={t('Schlüssel anlegen')} ok={t('Anlegen')} fields={[{ key: 'name', label: t('Name') }]} save={add} close={() => (adding = false)} />{/if}
{#if fresh}<SecretSheet title={fresh.name} say={t('Den Schlüssel siehst du nur jetzt.')} secret={fresh.key} close={() => (fresh = null)} />{/if}
