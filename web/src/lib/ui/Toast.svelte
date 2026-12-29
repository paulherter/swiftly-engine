<script lang="ts">
  import Line from '../parts/Toast.svelte';
  // The line of the pages that keep it in their own state; new code calls toast() of parts/toast.ts.
  let { message, done }: { message: string; done: () => void } = $props();
</script>

<Line text={message} {done} />
