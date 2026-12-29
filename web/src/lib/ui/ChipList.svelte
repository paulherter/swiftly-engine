<script lang="ts">
  import Field from '../parts/Field.svelte';
  import Sign from '../parts/Sign.svelte';
  import { t } from '../i18n';

  // A list of short names (studios, tags) with a field to add one. `change` runs after every add or remove.
  let { items, label, addLabel, change }: { items: string[]; label: string; addLabel: string; change: (next: string[]) => void } = $props();
  let draft = $state('');

  function add() {
    const v = draft.trim();
    if (!v) return;
    draft = '';
    if (items.some((x) => x.toLowerCase() === v.toLowerCase())) return;
    change([...items, v]);
  }
  const drop = (i: number) => change(items.filter((_, n) => n !== i));
</script>

{#if items.length > 0}
  <ul aria-label={label}>
    {#each items as it, i (it)}
      <li class="s-c"><span>{it}</span><button type="button" aria-label={t('{name} entfernen', { name: it })} onclick={() => drop(i)}><Sign n="close" s={12} /></button></li>
    {/each}
  </ul>
{/if}
<Field label={addLabel} maxlength={100} autocomplete="off" bind:value={draft} onkeydown={(e) => e.key === 'Enter' && (e.preventDefault(), add())}>
  {#snippet tail()}{#if draft.trim()}<button type="button" aria-label={t('Hinzufügen')} onclick={add}><Sign n="plus" /></button>{/if}{/snippet}
</Field>

<style>
  ul {
    display: flex;
    flex-wrap: wrap;
    gap: var(--p-6);
    margin: 0 0 var(--p-8);
    padding: 0;
    list-style: none;
  }

  li {
    --r: var(--r-s);

    display: flex;
    align-items: center;
    max-width: 100%;
    height: var(--h-chip);
    padding-left: var(--p-10);
    background: var(--color-surface-raised);
    font-size: var(--p-13);
    line-height: var(--p-16);
  }

  li span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  li button {
    display: grid;
    flex: none;
    place-items: center;
    width: var(--p-30);
    height: 100%;
    color: var(--color-text-secondary);
  }
</style>
