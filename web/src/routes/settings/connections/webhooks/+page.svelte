<script lang="ts">
  import { goto } from '#lib/settings/go';
  import { onMount } from 'svelte';
  import { admin, type NotifyTarget } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { t } from '#lib/i18n';
  import { cleanUrl } from '#lib/import/seerr';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Form from '#lib/settings/Form.svelte';
  import Inbound from '#lib/settings/Inbound.svelte';
  import { href } from '#lib/settings/pages';
  import Wait from '#lib/settings/Wait.svelte';
  import { eventsLine, FIRST_EVENTS } from '#lib/settings/webhook-rules';
  import { features } from '#lib/state/features.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<NotifyTarget[]>>(loading);
  let adding = $state(false);
  async function load() {
    view = loading;
    view = await settle(async () => (await admin.notifications()).targets);
  }
  onMount(() => void load());

  async function add(v: Record<string, string>) {
    const url = cleanUrl(v.url);
    if (!url) return t('Die Adresse beginnt mit http:// oder https://.');
    try {
      const { id } = await admin.notifyCreate({ name: v.name.trim(), kind: 'webhook', url, events: FIRST_EVENTS });
      // Straight on to its events.
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      void goto(href(`connections/webhooks/${id}`));
    } catch (e) {
      return errorText(e);
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(list)}
    <Cells title={t('Swiftly meldet')}>
      {#each list as x (x.id)}
        <Cell n="link" title={x.name} sub={x.lastOk === false ? t('Zuletzt nicht angekommen') : eventsLine(x)} badSub={x.lastOk === false} value={x.enabled ? '' : t('Aus')} end="go" href={href(`connections/webhooks/${x.id}`)} />
      {:else}<Cell tone="nix" title={t('Noch keine Webhooks')} />{/each}
      <Cell n="plus" tone="add" title={t('Webhook hinzufügen')} onclick={() => (adding = true)} />
    </Cells>
    {#if features.on('hooks')}<Inbound />{/if}
  {/snippet}
</Wait>
{#if adding}<Form title={t('Webhook hinzufügen')} ok={t('Hinzufügen')} fields={[{ key: 'name', label: t('Name'), max: 80 }, { key: 'url', label: t('Adresse'), placeholder: 'https://example.com/hook' }]} save={add} close={() => (adding = false)} />{/if}
