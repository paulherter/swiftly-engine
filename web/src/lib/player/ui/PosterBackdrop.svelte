<script lang="ts">
  import { imageUrl } from '#lib/api/client';
  import type { Item } from '#lib/api/types';
  import { heroPicture } from '#lib/detail-rules';

  // What stands behind the player while there is no picture (app: PlayerBackdrop.swift): the title's own picture in
  // the upper part, blurred and dark, running out into black. Also behind the controls while another device plays.
  // An episode has only its still; a title without any picture leaves the ground alone.
  let { item }: { item: Pick<Item, 'id' | 'rev' | 'images'> | null } = $props();
  const kind = $derived(heroPicture(item?.images));
</script>

<div class="behind" aria-hidden="true">{#if item && kind}<img src={imageUrl(item.id, kind, 600, item.rev)} alt="" />{/if}</div>

<style>
  .behind {
    position: absolute;
    inset: 0;
    background: var(--player-ground);
    overflow: hidden;
    pointer-events: none;
  }
  img {
    position: absolute;
    left: -15%;
    width: 130%;
    height: 62%;
    object-fit: cover;
    filter: var(--player-blur-backdrop);
    animation: come var(--motion-page);
  }
  .behind::after {
    content: '';
    position: absolute;
    inset: 0;
    background: var(--player-scrim-loading);
  }
  @keyframes come {
    from {
      opacity: 0;
    }
  }
</style>
