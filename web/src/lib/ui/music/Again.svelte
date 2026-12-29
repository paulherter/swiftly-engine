<script lang="ts">
  import { resolve } from '$app/paths';
  import type { AlbumCard } from '../../api/music';
  import { t } from '../../i18n';
  import { music } from '../../state/music-player.svelte';
  import Cover from './Cover.svelte';
  import Waves from './Waves.svelte';

  // "Weiterhören": nine equal rows, cover and words (app: WideStartPage.swift, WideListenAgain); eight where only two columns fit.
  let { albums }: { albums: AlbumCard[] } = $props();
</script>

<section class="s-again9">
  <div class="rail-head"><h2>{t('Weiterhören')}</h2></div>
  <div>
    {#each albums as a (a.id)}
      {@const on = music.now?.album?.id === a.id}
      <a class="s-way s-c" href={resolve('/music/album/[id]', { id: a.id })}><span class="s-art s-c"><Cover cover={a.cover} name={a.title} width={160} eager /></span><span class="s-words" class:s-now={on}><b>{a.title}</b><span>{a.artist?.name ?? ''}</span></span>{#if on}<Waves />{/if}</a>
    {/each}
  </div>
</section>
