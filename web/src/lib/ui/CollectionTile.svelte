<script lang="ts">
  import { resolve } from '$app/paths';
  import { v1 } from '../api/client';
  import type { Item } from '../api/types';
  import StackTile from './StackTile.svelte';

  let { item }: { item: Item } = $props();
</script>

<StackTile name={item.title} href={resolve('/collection/[id]', { id: item.id })} load={() => v1.collectionItems(item.id, { limit: 1 }).then((p) => ({ total: p.total, first: p.items[0] }))} />
