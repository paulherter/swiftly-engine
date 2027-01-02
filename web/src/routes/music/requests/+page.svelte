<script lang="ts">
  import PlaylistWish from '#lib/ui/music/PlaylistWish.svelte';
  import MusicWish from '#lib/ui/music/MusicWish.svelte';
  import { t } from '#lib/i18n';
  import '#lib/ui/music/music.css';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { musicFlag } from '#lib/state/music.svelte';
  // Without the right (or on a server that fetches no music) there is nothing to ask for here.
  $effect(() => { if (musicFlag.ready && !musicFlag.wish) void goto(resolve('/music'), { replace: true }); });
</script>

<svelte:head><title>{t('Anfragen')} · Swiftly</title></svelte:head>

<div class="content pad-top barrow" style="gap: 0; padding-bottom: 0">
  <h1 class="libtitle">{t('Anfragen')}</h1>
</div>
<div class="under">{#if musicFlag.wish}<PlaylistWish /><MusicWish flush />{/if}</div>

<style>
  .under {
    margin-top: var(--space-5);
  }

  .under :global(.content) {
    padding-top: 0;
  }
</style>
