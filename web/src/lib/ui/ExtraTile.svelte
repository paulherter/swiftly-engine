<script lang="ts">
  // One extra (trailer, featurette …) as a landscape tile: same shape as every landscape tile, kind and runtime under the title.
  import { resolve } from '$app/paths';
  import type { Extra } from '../api/types';
  import { duration } from '../format';
  import { extraKindLabel } from '../extras-rules';
  import Art from './Art.svelte';

  let { extra }: { extra: Extra } = $props();
  const sub = $derived(duration(extra.runtimeMs) || extraKindLabel(extra.kind));
</script>

<a class="tile" href={resolve('/play/[id]', { id: extra.id })}>
  <div class="pic s-c land ex">
    <Art has={!!extra.image} id={extra.id} kind="primary" width={480} color={extra.image?.color} symbol="film" />
  </div>
  <div class="tt"><b>{extra.title}</b><span>{sub}</span></div>
</a>
