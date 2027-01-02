<script lang="ts" generics="V extends string | number | boolean | null">
  // A row with one value out of a list: the value stands on the right, a press opens the list with a tick.
  // `level`: the values are amounts. In the window of the settings a line to pull on stands there, with the value beside it.
  import { getContext, onDestroy } from 'svelte';
  import Cell from '../parts/Cell.svelte';
  import type { SignName } from '../parts/Sign.svelte';
  import Slide from '../parts/Slide.svelte';
  import { openMenu } from '../parts/menu';
  let { n, title, sub, list, value, level = false, disabled = false, change }: { n?: SignName; title: string; sub?: string; list: [V, string][]; value: V; level?: boolean; disabled?: boolean; change: (v: V) => void } = $props();
  const win = getContext<(() => boolean) | undefined>('s-win');
  const last = $derived(list.length - 1);
  const near = (x: number) => Math.round(x * last);

  // Where it is pulled to: said at once, sent when the hand or the keys rest.
  let held = $state<number | null>(null);
  const at = $derived(held ?? Math.max(0, list.findIndex(([v]) => v === value)));
  let soon: ReturnType<typeof setTimeout> | undefined;
  function send() {
    clearTimeout(soon);
    if (held === null) return;
    const v = list[held]?.[0];
    held = null;
    if (v !== undefined && v !== value) change(v);
  }
  function set(x: number) {
    held = near(x);
    clearTimeout(soon);
    soon = setTimeout(send, 300);
  }
  onDestroy(send);
</script>

{#if level && last > 0 && win?.()}
  <Cell {n} {title} {sub}
    >{#snippet tail()}<span class="s-level" inert={disabled}
        ><Slide label={title} value={at / last} step={1 / last} say={(x) => list[near(x)]?.[1] ?? ''} onmove={(x) => x !== null && (clearTimeout(soon), (held = near(x)))} onset={set} /><span>{list[at]?.[1] ?? ''}</span></span
      >{/snippet}</Cell
  >
{:else}
  <Cell {n} {title} {sub} value={list.find(([v]) => v === value)?.[1] ?? ''} end="menu" {disabled} onclick={(e) => openMenu(e.currentTarget, { title, rows: list.map(([v, label]) => ({ label, on: v === value, pick: () => void (v !== value && change(v)) })) })} />
{/if}
