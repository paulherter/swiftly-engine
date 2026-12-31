<script lang="ts" generics="T">
  // A page of the settings while its data is on the way, when it did not come, and when it is there.
  import type { Snippet } from 'svelte';
  import { t } from '../i18n';
  import Btn from '../parts/Btn.svelte';
  import State from '../parts/State.svelte';
  import type { Load } from '../state/load';
  let { view, again, children }: { view: Load<T>; again: () => void; children: Snippet<[T]> } = $props();
</script>

{#if view.kind === 'ready'}{@render children(view.data)}
{:else if view.kind === 'loading'}
  {#each [0, 4] as g (g)}
    <section class="s-cells" aria-busy="true"><div class="s-card s-c">{#each [1, 2, 3, 4] as i (i)}<div class="s-cell"><span class="s-cn s-cs"><i class="s-sk s-c sign"></i></span><span class="s-sk" style={`width: ${110 + ((g + i) * 37) % 90}px`}></span></div>{/each}</div></section>
  {/each}
{:else}
  <State n={view.kind === 'offline' ? 'nowifi' : 'warn'} title={view.kind === 'offline' ? t('Server antwortet nicht') : t('Hat nicht geklappt')} number={view.kind === 'error' ? view.number : undefined} alert>{#snippet ways()}<Btn n="reload" compact onclick={again}>{t('Nochmal')}</Btn>{/snippet}</State>
{/if}

<style>
  .sign {
    width: var(--p-20);
    height: var(--p-20);
  }
</style>
