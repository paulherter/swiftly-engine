<script lang="ts" generics="V extends string | number">
  // Several values out of a list, with a ring each. What was chosen goes out once, when the sheet closes.
  import { untrack } from 'svelte';
  import { t } from '../i18n';
  import Row from '../parts/Row.svelte';
  import Sheet from '../parts/Sheet.svelte';
  let { title, list, chosen, done }: { title: string; list: [V, string][]; chosen: V[]; done: (v: V[]) => void } = $props();
  let now = $state(untrack(() => [...chosen]));
  const flip = (v: V) => (now = now.includes(v) ? now.filter((x) => x !== v) : [...now, v]);
</script>

<Sheet {title} close={() => done(now)}>
  {#each list as [v, name] (v)}<Row kind="pick" title={name} on={now.includes(v)} onclick={() => flip(v)} />{/each}
  {#snippet end()}<button type="button" onclick={() => done(now)}>{t('Fertig')}</button>{/snippet}
</Sheet>
