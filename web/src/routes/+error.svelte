<script lang="ts">
  import { page } from '$app/state';
  import { resolve } from '$app/paths';
  import Btn from '#lib/parts/Btn.svelte';
  import State from '#lib/parts/State.svelte';
  import { t } from '#lib/i18n';

  // Inside the app frame (the bars stay). A page that is not there, or one that broke: calm words and a way home.
  // Mostly its code did not arrive, as when a phone leaves the Wi-Fi on the press: loading it again is the way on.
  const missing = $derived(page.status === 404);
  const title = $derived(missing ? t('Diese Seite gibt es nicht') : t('Das hat nicht geklappt'));
</script>

<svelte:head><title>{title} · Swiftly</title></svelte:head>

<div class="s-page whole">
  <State n={missing ? 'mag' : 'warn'} {title} alert>
    {#snippet ways()}
      {#if !missing}<Btn compact n="reload" onclick={() => location.reload()}>{t('Nochmal versuchen')}</Btn>{/if}
      <Btn compact kind={missing ? 'main' : 'side'} n="home" href={resolve('/')}>{t('Zur Startseite')}</Btn>
    {/snippet}
  </State>
</div>

<style>
  .whole {
    display: grid;
    min-height: 100dvh;
    place-content: center;
  }
</style>
