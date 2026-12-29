<script lang="ts">
  import type { Row } from '../menus';
  import MenuRow from './MenuRow.svelte';

  // The rows of one page of `menus.ts`: choices, and the quiet lines between them.
  let { rows, onpick }: { rows: Row[]; onpick: (id: string) => void } = $props();
</script>

{#each rows as r, n (n)}
  {#if r.kind === 'check'}
    <MenuRow label={r.label} tech={r.tech} value={r.detail} on={r.on} disabled={r.disabled} onclick={() => onpick(r.id)} />
  {:else if r.kind === 'rule'}
    <hr />
  {/if}
{/each}

<style>
  hr {
    flex: none;
    height: 1px;
    margin: var(--space-snug) var(--player-menu-pad);
    border: 0;
    background: var(--color-line-hair);
  }
</style>
