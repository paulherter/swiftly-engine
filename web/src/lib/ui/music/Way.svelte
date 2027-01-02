<script lang="ts">
  import type { MusicCover } from '../../api/music';
  import Cover from './Cover.svelte';

  // One hit that stands alone: its picture, its name and a line, as the newest release on the page of an artist.
  type Props = { href?: string; onclick?: () => void; cover?: MusicCover | null; url?: string; round?: boolean; name: string; sub?: string };
  let { href, onclick, cover, url, round = false, name, sub = '' }: Props = $props();
</script>

{#snippet body()}<span class="s-art s-c" class:s-rnd={round}><Cover {cover} {url} {name} width={160} person={round} /></span><span class="s-words"><b>{name}</b>{#if sub}<span>{sub}</span>{/if}</span>{/snippet}

<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
{#if href}<a class="s-way s-c" {href}>{@render body()}</a>
{:else}<button type="button" class="s-way s-c whole" {onclick}>{@render body()}</button>{/if}

<style>
  .whole {
    width: 100%;
    text-align: start;
  }
</style>
