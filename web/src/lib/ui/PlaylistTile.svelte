<script lang="ts">
  import { resolve } from '$app/paths';
  import { v1 } from '../api/client';
  import type { Playlist } from '../api/playlists';
  import StackTile from './StackTile.svelte';

  let { list }: { list: Playlist } = $props();
</script>

<StackTile name={list.name} total={list.itemCount} href={resolve('/playlist/[id]', { id: list.id })} load={() => v1.playlist(list.id, { limit: 1 }).then((p) => ({ total: p.total, first: p.items[0]?.item }))} />
