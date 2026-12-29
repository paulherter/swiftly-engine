<script lang="ts" generics="T extends string | number">
  import type { Snippet } from 'svelte';
  // The switch between a few words on a settings row: the field glides under the chosen one.
  // `face` draws a choice instead of its word (a letter in its size or colour); the word is still what is read out.
  let { label, list, value, change, face }: { label: string; list: [T, string][]; value: T; change: (v: T) => void; face?: Snippet<[T]> } = $props();
  const at = $derived(Math.max(0, list.findIndex(([v]) => v === value)));
  let el: HTMLSpanElement;
  function key(e: KeyboardEvent) {
    const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
    if (!step) return;
    e.preventDefault();
    const i = (at + step + list.length) % list.length;
    change(list[i][0]);
    el.querySelectorAll('button')[i].focus();
  }
</script>

<!-- svelte-ignore a11y_interactive_supports_focus -->
<span bind:this={el} class="s-segs" role="radiogroup" aria-label={label} style="

--n: {list.length}; --i: {at}" onkeydown={key}
  ><i></i>{#each list as [v, word], i (v)}<button type="button" role="radio" aria-checked={i === at} tabindex={i === at ? 0 : -1} aria-label={face ? word : undefined} onclick={() => change(v)}>{#if face}{@render face(v)}{:else}{word}{/if}</button>{/each}</span
>
