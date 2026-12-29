<script lang="ts">
  import { imageUrl } from '../api/client';
  import { tonesOf } from '../image-tone';
  import { shines } from '../state/ground.svelte';

  // The soft light behind the top of a root page, in the hue of its first picture (the apps' RootGlow). `hue` sets it by hand, `null` is
  // no light. Without `id` and `hue` the page does not know yet. It draws nothing itself: the ground stands in the layout (Ground.svelte).
  let { id = '', kind = 'primary', rev, hue }: { id?: string; kind?: 'backdrop' | 'primary'; rev?: number | string; hue?: number | null } = $props();
  let found = $state<number | null>();
  $effect(() => {
    const i = id;
    if (!i) return;
    void tonesOf(imageUrl(i, kind, 64, rev)).then((l) => i === id && (found = l[0] ?? null));
  });
  shines('light', () => (hue === undefined ? found : hue));
</script>
