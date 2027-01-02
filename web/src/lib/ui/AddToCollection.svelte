<script lang="ts">
  import { onMount } from 'svelte';
  import Sheet from '../parts/Sheet.svelte';
  import Row from '../parts/Row.svelte';
  import Btn from '../parts/Btn.svelte';
  import { toast } from '../parts/toast';
  import NameSheet from './NameSheet.svelte';
  import { admin } from '../api/admin';
  import { v1 } from '../api/client';
  import type { Item } from '../api/types';
  import { settle, loading, type Load } from '../state/load';
  import { t } from '../i18n';

  // Put films and series into a collection: pick one or make a new one on the spot (administrators).
  let { itemIds, close }: { itemIds: string[]; close: () => void } = $props();
  let lists = $state<Load<Item[]>>(loading);
  let step = $state<'pick' | 'new'>('pick');
  let busy = $state('');
  let failed = $state(false);

  async function load() {
    lists = loading;
    lists = await settle(
      () => v1.items({ kind: 'collection', recursive: true, sort: 'name', limit: 500 }).then((p) => p.items),
      (l) => l.length === 0
    );
    if (lists.kind === 'empty') step = 'new';
  }
  onMount(() => void load());

  async function add(c: Item) {
    if (busy) return;
    busy = c.id;
    failed = false;
    try {
      const { added } = await admin.collectionAdd(c.id, itemIds);
      close();
      if (added) toast(t('In „{name}“', { name: c.title }));
      else toast(t('Steht schon drin'), 'info');
    } catch {
      failed = true;
      busy = '';
    }
  }
  async function create(name: string) {
    await admin.collectionCreate(name, itemIds);
    close();
    toast(t('In „{name}“', { name }));
  }
</script>

{#if step === 'new'}
  <NameSheet title={t('Neue Sammlung')} action={t('Anlegen')} save={create} {close} />
{:else}
  <Sheet title={t('Zur Sammlung')} {close}>
    {#if lists.kind === 'loading'}
      <div class="wait" aria-busy="true"><span class="s-sk s-c"></span><span class="s-sk s-c"></span></div>
    {:else if lists.kind === 'offline' || lists.kind === 'error'}
      <p class="s-say" role="alert">{lists.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : t('Das hat nicht geklappt. Versuch es noch mal.')}</p>
      <div class="again"><Btn kind="word" n="reload" onclick={load}>{t('Nochmal versuchen')}</Btn></div>
    {:else if lists.kind === 'ready'}
      <Row n="plus" title={t('Neue Sammlung')} disabled={busy !== ''} onclick={() => (step = 'new')} />
      {#each lists.data as c (c.id)}
        <Row title={c.title} aria-busy={busy === c.id} disabled={busy !== '' && busy !== c.id} onclick={() => add(c)} />
      {/each}
      {#if failed}<p class="s-say s-err" role="alert">{t('Das hat nicht geklappt. Versuch es noch mal.')}</p>{/if}
    {/if}
    {#snippet end()}<button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>{/snippet}
  </Sheet>
{/if}

<style>
  .wait {
    display: grid;
    gap: var(--p-8);
    padding: var(--p-8) var(--p-20) var(--p-14);
  }

  .wait span {
    height: var(--p-36);
  }

  .again {
    padding: 0 var(--p-8) var(--p-8);
  }
</style>
