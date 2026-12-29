<script lang="ts">
  import type { HTMLTextareaAttributes } from 'svelte/elements';

  // Several lines to type in, three high.
  let { label, value = $bindable(''), placeholder, ...rest }: { label: string; value?: string } & Omit<HTMLTextareaAttributes, 'value'> = $props();
</script>

<label class="s-field s-c s-area"><textarea aria-label={label} {placeholder} bind:value {...rest}></textarea></label>
