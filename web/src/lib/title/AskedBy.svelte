<script lang="ts">
  import type { RequestRow } from '../api/types';
  import { t } from '../i18n';
  import { requestWords } from '../requests';
  import { session } from '../state/session.svelte';

  // Who asked, whether for 4K, for which seasons, and why a request does not go on. Without anything to say it draws nothing.
  let { request }: { request: RequestRow } = $props();
  const words = $derived(requestWords(request, session.user));
</script>

{#each words as w, i (i)}{#if i}{#if w.why}<br />{:else}{' · '}{/if}{/if}{#if w.by}{t('Angefragt von')} <b>{w.by}</b>{:else if w.what}{w.what}{:else if w.seasons}{w.seasons}{:else}{t('Grund:')} <b>{w.why}</b>{/if}{/each}
