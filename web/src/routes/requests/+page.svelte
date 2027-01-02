<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import VideoWish from '#lib/ui/VideoWish.svelte';
  import { requestsFlag } from '#lib/state/requests.svelte';
  import { musicFlag } from '#lib/state/music.svelte';
  import { navRows } from '#lib/nav.svelte';
  import { t } from '#lib/i18n';

  // On a phone this area can have no place in the bar at the bottom (live TV has it, or requests are off): then the page says its name itself.
  const at = $derived(navRows(false).findIndex((r) => r.id === '/requests'));
  const named = $derived(at >= 0 && at < 4);

  // Anfragen of the Player half: films and series. Music has its own page in the Music half.
  onMount(async () => {
    await Promise.all([requestsFlag.refresh(), musicFlag.refresh()]);
    if (!requestsFlag.enabled && musicFlag.wish && musicFlag.pages) await goto(resolve('/music/requests'), { replace: true });
  });
</script>

<svelte:head><title>{t('Anfragen')} · Swiftly</title></svelte:head>

<div class="content pad-top barrow asks">
  <h1 class="libtitle" class:named>{t('Anfragen')}</h1>
  <VideoWish />
</div>

<style>
  .asks {
    gap: 0;
  }

  /* The bar beside or below it says it. */
  .libtitle {
    margin-bottom: var(--space-5);
  }

  .named {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }

  @media (min-width: 760px) {
    .libtitle {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
    }
  }
</style>
