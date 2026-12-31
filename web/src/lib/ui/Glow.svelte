<script lang="ts">
  import { imageUrl, type Marked } from '../api/client';
  import { tonesOf } from '../image-tone';
  import { shines } from '../state/ground.svelte';

  // The soft light behind the top of a root page, in the hue of its first picture (the apps' RootGlow). `hue` sets it by hand, `null` is
  // no light. Without `id` and `hue` the page does not know yet. It draws nothing itself: the ground stands in the layout (Ground.svelte).
  let { id = '', kind = 'primary', of, hue }: { id?: string; kind?: 'backdrop' | 'primary'; of?: Marked; hue?: number | null } = $props();
  let found = $state<number | null>();
  const url = $derived(imageUrl(id, kind, 64, of));
  $effect(() => {
    const i = id;
    if (!i) return;
    void tonesOf(url).then((l) => i === id && (found = l[0] ?? null));
  });
  shines('light', () => (hue === undefined ? found : hue));
</script>
