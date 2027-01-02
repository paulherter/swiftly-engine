<script lang="ts">
  // The keywords of a rule: looked for by their words, kept by their number. What was chosen goes out once, when the sheet closes.
  import { untrack } from 'svelte';
  import { admin, type Keyword } from '../api/admin';
  import { t } from '../i18n';
  import Field from '../parts/Field.svelte';
  import Row from '../parts/Row.svelte';
  import Sheet from '../parts/Sheet.svelte';
  import { settle, type Load } from '../state/load';
  let { chosen, words, done }: { chosen: number[]; /** names that are known; what is chosen here is added */ words: Record<number, string>; done: (v: number[]) => void } = $props();
  let now = $state(untrack(() => [...chosen]));
  function flip(k: Keyword) {
    words[k.id] = k.name;
    now = now.includes(k.id) ? now.filter((x) => x !== k.id) : [...now, k.id];
  }

  // An older answer never replaces a newer one.
  let q = $state('');
  let hits = $state<Load<Keyword[]> | null>(null);
  $effect(() => {
    const asked = q.trim();
    if (asked.length < 2) return void (hits = null);
    let old = false;
    const wait = setTimeout(async () => {
      const r = await settle(() => admin.keywords(asked));
      if (!old) hits = r;
    }, 300);
    return () => {
      old = true;
      clearTimeout(wait);
    };
  });
  // Before anything is typed: what is chosen, also what was just taken out again.
  const before = $derived([...new Set([...chosen, ...now])].map((id): Keyword => ({ id, name: words[id] ?? String(id) })));
</script>

<Sheet title={t('Stichwörter')} close={() => done(now)}>
  <Field n="mag" type="search" label={t('Suchen')} bind:value={q} />
  {#if !hits}
    {#each before as k (k.id)}<Row kind="pick" title={k.name} on={now.includes(k.id)} onclick={() => flip(k)} />{/each}
  {:else if hits.kind === 'ready'}
    {#each hits.data as k (k.id)}<Row kind="pick" title={k.name} on={now.includes(k.id)} onclick={() => flip(k)} />{:else}<p class="s-say">{t('Nichts gefunden')}</p>{/each}
  {:else if hits.kind === 'error'}<p class="s-say" role="alert">{t('Hat nicht geklappt')}</p>{/if}
  {#snippet end()}<button type="button" onclick={() => done(now)}>{t('Fertig')}</button>{/snippet}
</Sheet>
