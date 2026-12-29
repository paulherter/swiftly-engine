<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import VideoWish from '#lib/ui/VideoWish.svelte';
  import { requestsFlag } from '#lib/state/requests.svelte';
  import { musicFlag } from '#lib/state/music.svelte';
  import { t } from '#lib/i18n';

  // Anfragen of the Player half: films and series. Music has its own page in the Music half.
  onMount(async () => {
    await Promise.all([requestsFlag.refresh(), musicFlag.refresh()]);
    if (!requestsFlag.enabled && musicFlag.wish && musicFlag.pages) await goto(resolve('/music/requests'), { replace: true });
  });
</script>

<svelte:head><title>{t('Anfragen')} · Swiftly</title></svelte:head>

<div class="content pad-top barrow asks">
  <h1 class="said">{t('Anfragen')}</h1>
  <VideoWish />
</div>

<style>
  .asks {
    gap: 0;
  }

  /* The bar beside or below it says it. */
  .said {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
