<script lang="ts">
  // The end of a list that grows: when it comes near the window, `more` brings the next part. `at`: how long the list is, so it looks
  // again after every part.
  let { more, at }: { more: () => void; at: number } = $props();
  let end = $state<HTMLElement>();
  $effect(() => {
    void at;
    if (!end) return;
    const io = new IntersectionObserver((l) => l.some((x) => x.isIntersecting) && more(), { rootMargin: '1200px' });
    io.observe(end);
    return () => io.disconnect();
  });
</script>

<div bind:this={end} aria-hidden="true"></div>
