<script lang="ts">
  import Chip from '../parts/Chip.svelte';
  import Sign, { type SignName } from '../parts/Sign.svelte';
  import { openMenu } from '../parts/menu';

  // A chip that opens a menu of choices. `lit`: the choice is not the usual one.
  let { value, entries, selected, onselect, n, label, lit }: { value: string; entries: { id: string; label: string }[]; selected: string; onselect: (id: string) => void; n?: SignName; label: string; lit?: boolean } = $props();
</script>

<Chip {n} on={lit} aria-haspopup="menu" aria-label="{label}: {value}" onclick={(e) => openMenu(e.currentTarget, { title: label, rows: entries.map((x) => ({ label: x.label, on: x.id === selected, pick: () => onselect(x.id) })) })}><span class="s-value">{value}<Sign n="down" s={14} /></span></Chip>
