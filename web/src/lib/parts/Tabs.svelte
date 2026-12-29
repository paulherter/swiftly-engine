<script lang="ts" generics="T extends string">
  import Sign from './Sign.svelte';

  // The tabs over a line; the mark is moved, never laid out again. `arrow`: the first tab opens a menu when it is pressed again.
  let { list, value, change, arrow, label }: { list: [T, string][]; value: T; change: (v: T) => void; arrow?: (b: HTMLElement) => void; label: string } = $props();
  let box: HTMLDivElement;
  let mark = $state('');
  function line() {
    const b = box?.querySelector<HTMLElement>('[aria-selected=true]');
    if (b) mark = `translateX(${b.offsetLeft}px) scaleX(${b.offsetWidth / 100})`;
  }
  $effect(() => {
    void value;
    void list;
    line();
    const seen = new ResizeObserver(line);
    seen.observe(box);
    document.fonts?.ready.then(line);
    return () => seen.disconnect();
  });
  function key(e: KeyboardEvent) {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (!step) return;
    e.preventDefault();
    const i = (list.findIndex(([v]) => v === value) + step + list.length) % list.length;
    change(list[i][0]);
    box.querySelectorAll('button')[i].focus();
  }
</script>

<!-- svelte-ignore a11y_interactive_supports_focus -->
<div bind:this={box} class="s-ptabs" role="tablist" aria-label={label} onkeydown={key}>
  {#each list as [v, word], i (v)}
    {@const on = v === value}
    <button type="button" role="tab" aria-selected={on} tabindex={on ? 0 : -1} aria-haspopup={!i && arrow ? 'menu' : undefined} onclick={(e) => (on && !i && arrow ? arrow(e.currentTarget) : change(v))}>{word}{#if !i && arrow}<Sign n="down" />{/if}</button>
  {/each}
  <i class="s-ln" style:transform={mark}></i>
</div>
