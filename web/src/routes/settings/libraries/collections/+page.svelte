<script lang="ts">
  import { goto } from '#lib/settings/go';
  import { onMount } from 'svelte';
  import { admin } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import { everyPage } from '#lib/api/every-page';
  import type { Item } from '#lib/api/types';
  import { errorText } from '#lib/api/error-text';
  import { lang, t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Form from '#lib/settings/Form.svelte';
  import { href } from '#lib/settings/pages';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import Art from '#lib/ui/Art.svelte';

  let view = $state<Load<Item[]>>(loading);
  let making = $state(false);
  async function load() {
    view = loading;
    view = await settle(async () => (await everyPage((cursor) => v1.items({ kind: 'collection', recursive: true, limit: 500, cursor }))).sort((a, b) => a.title.localeCompare(b.title, lang)));
  }
  onMount(() => void load());

  async function make(v: Record<string, string>) {
    try {
      const { id } = await admin.collectionCreate(v.name.trim());
      // Straight on to its titles.
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      void goto(href(`libraries/collections/${id}`));
    } catch (e) {
      return errorText(e);
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(list)}
    <Cells>
      {#each list as c (c.id)}
        {#if c.image}<Cell title={c.title} end="go" href={href(`libraries/collections/${c.id}`)}>{#snippet head()}<span class="s-mini-p s-c"><Art id={c.id} kind="primary" width={120} /></span>{/snippet}</Cell>
        {:else}<Cell n="stack" title={c.title} end="go" href={href(`libraries/collections/${c.id}`)} />{/if}
      {:else}<Cell tone="nix" title={t('Noch keine Sammlungen')} />{/each}
      <Cell n="plus" tone="add" title={t('Neue Sammlung')} verb={t('Anlegen')} onclick={() => (making = true)} />
    </Cells>
  {/snippet}
</Wait>
{#if making}<Form title={t('Neue Sammlung')} ok={t('Anlegen')} fields={[{ key: 'name', label: t('Name') }]} save={make} close={() => (making = false)} />{/if}
