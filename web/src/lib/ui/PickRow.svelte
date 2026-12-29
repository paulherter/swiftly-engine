<script lang="ts" generics="T extends string | number | null">
  import { openMenu } from '../parts/menu';
  import Row from '../parts/Row.svelte';

  // A row of a sheet with its value; pressed, it opens the menu of the others.
  let { title, value, list, change }: { title: string; value: T; list: [T, string][]; change: (v: T) => void } = $props();
</script>

<Row kind="choice" {title} value={list.find(([v]) => v === value)?.[1] ?? ''} aria-haspopup="menu" onclick={(e) => openMenu(e.currentTarget, { title, rows: list.map(([v, label]) => ({ label, on: v === value, pick: () => change(v) })) })} />
