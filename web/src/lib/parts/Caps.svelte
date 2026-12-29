<script lang="ts" generics="T extends string">
  // A choice between a few words in a sheet: capsules side by side, the chosen one white. More than fit go into a second line.
  let { label, list, value, change }: { label: string; list: [T, string][]; value: T; change: (v: T) => void } = $props();
  let el: HTMLDivElement;
  function key(e: KeyboardEvent) {
    const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
    if (!step) return;
    e.preventDefault();
    const i = (list.findIndex(([v]) => v === value) + step + list.length) % list.length;
    change(list[i][0]);
    el.querySelectorAll('button')[i].focus();
  }
</script>

<!-- svelte-ignore a11y_interactive_supports_focus -->
<div bind:this={el} class="s-caps" role="radiogroup" aria-label={label} onkeydown={key}>
  {#each list as [v, word] (v)}<button type="button" role="radio" aria-checked={v === value} tabindex={v === value ? 0 : -1} onclick={() => change(v)}>{word}</button>{/each}
</div>
