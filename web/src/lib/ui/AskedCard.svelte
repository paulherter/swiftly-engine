<script lang="ts">
  import { imageUrl } from '../api/items';
  import type { Deletion } from '../api/types';
  import { deletionPeople, deletionWord, isMusic, musicWhat } from '../deletions';
  import Sign from '../parts/Sign.svelte';
  import type { AskedCard } from '../request-cards';
  import { kindWord } from '../requests';
  import { meetOutside, titleHref } from '../title/outside';
  import AskedFace from './AskedFace.svelte';
  import { poster } from './poster';

  // What was asked for of one title: which seasons, where they stand, who asked and when. It opens the title with the request that needs somebody.
  // A wish for it to be deleted is the same card with the bin where the dot stands; it opens its own window.
  type Props = { /** more than one person asks on this server */ names: boolean; /** it lies on a card that holds more than this */ bare?: boolean } & ({ card: AskedCard; deletion?: undefined; pick?: undefined } | { deletion: Deletion; pick: () => void; card?: undefined });
  let { card, deletion, names, bare = false, pick }: Props = $props();
  const r = $derived(card ? card.lead : deletion!);
  const music = $derived(!!deletion && isMusic(deletion));
  const sub = $derived(deletion && music ? musicWhat(deletion) : [r.year, kindWord(r as { kind: 'movie' | 'tv' })].filter(Boolean).join(' · '));
  /** The title has no picture, or it does not come. */
  let none = $state(false);
  let there = $state(false);
</script>

{#if card}
  <AskedFace title={card.lead.is4k ? `${r.title} 4K` : r.title} {sub} lines={card.lines} people={names ? card.people : []} at={card.at} progress={card.progress} href={titleHref(card.lead, card.lead.id)} onclick={() => meetOutside(card.lead)}>
    {#snippet picture()}<span class="art" use:poster={card.lead.poster}><span class="none"><Sign n={r.kind === 'tv' ? 'tv' : 'film'} s={28} /></span></span>{/snippet}
  </AskedFace>
{:else if deletion}
  <AskedFace bin {bare} square={music} title={r.title} {sub} lines={[{ ...deletionWord(deletion), seasons: deletion.seasons }]} people={names ? deletionPeople(deletion) : []} at={deletion.createdAt} onclick={pick}>
    {#snippet picture()}<span class="none"><Sign n={music ? 'music' : r.kind === 'tv' ? 'tv' : 'film'} s={28} /></span>{#if !none}<img src={imageUrl(deletion.itemId, 'primary', 240)} alt="" loading="lazy" class:loaded={there} onload={() => (there = true)} onerror={() => (none = true)} />{/if}{/snippet}
  </AskedFace>
{/if}

<style>
  .art {
    display: block;
    width: 100%;
    height: 100%;
    background: center / cover;
  }

  .art:global(.has-art) .none {
    display: none;
  }

  img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
</style>
