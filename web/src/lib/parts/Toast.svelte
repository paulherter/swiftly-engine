<script lang="ts">
  import { onMount } from 'svelte';
  import Sign, { type SignName } from './Sign.svelte';

  // A short line at the bottom that leaves by itself. Shown with toast() (toast.ts).
  let { text, n = 'tick', done }: { text: string; n?: SignName; done: () => void } = $props();
  let el: HTMLDivElement;
  let bye = $state(false);
  onMount(() => {
    el.showPopover();
    const out = setTimeout(() => (bye = true), 3000);
    const gone = setTimeout(done, 3300);
    return () => {
      clearTimeout(out);
      clearTimeout(gone);
    };
  });
</script>

<div bind:this={el} class="s-toast s-c" class:s-bye={bye} popover="manual" role="status"><Sign {n} />{text}</div>
