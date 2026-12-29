<script lang="ts">
  // One of the two tag lists of a person: the blocked ones, or the only ones that show.
  import { onMount } from 'svelte';
  import { admin } from '../api/admin';
  import { t } from '../i18n';
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import Sign from '../parts/Sign.svelte';
  import Form from './Form.svelte';
  import { one } from './person.svelte';
  import { place } from './place.svelte';
  let { list, title, none }: { list: 'blockedTags' | 'allowedTags'; title: string; none: string } = $props();
  $effect(() => void (place.title = title));

  let adding = $state(false);
  let known = $state<string[]>([]);
  onMount(() => void admin.tags().then((l) => (known = l), () => undefined));
  const tags = $derived(one.view.kind === 'ready' ? one.view.data.p[list] : []);
  async function add(v: Record<string, string>) {
    // The server keeps tags in small letters.
    const tag = v.tag.trim().toLowerCase();
    if (!tags.includes(tag) && !(await one.set({ [list]: [...tags, tag] }))) return t('Das hat nicht geklappt');
  }
</script>

<Cells>
  {#each tags as tag (tag)}
    <Cell n="tag" title={tag}>
      {#snippet tail()}<button type="button" class="s-b" aria-label={t('{tag} entfernen', { tag })} onclick={() => void one.set({ [list]: tags.filter((x) => x !== tag) })}><Sign n="close" /></button>{/snippet}
    </Cell>
  {:else}<Cell tone="nix" title={none} />{/each}
  <Cell n="plus" tone="add" title={t('Tag hinzufügen')} onclick={() => (adding = true)} />
</Cells>
{#if adding}<Form title={t('Tag hinzufügen')} ok={t('Hinzufügen')} fields={[{ key: 'tag', label: t('Tag|Schlagwort'), max: 60, suggest: known.filter((x) => !tags.includes(x)) }]} save={add} close={() => (adding = false)} />{/if}
