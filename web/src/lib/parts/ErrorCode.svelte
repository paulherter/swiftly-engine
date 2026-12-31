<script lang="ts">
  // The number of an error, small under its text: a page outside says the cause and what helps. Some have no page there.
  import type { ErrorNumber } from '../api/core';
  import { lang, t } from '../i18n';
  import { errorPage } from '../links';
  let { number }: { number?: ErrorNumber } = $props();
  const text = $derived(number && t('Fehler {number}', { number: number.id }));
</script>

{#if number?.page}
  <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
  <a class="s-code" href={errorPage(number.id, lang === 'de')} target="_blank" rel="noopener">{text}</a>
{:else if number}
  <span class="s-code">{text}</span>
{/if}
