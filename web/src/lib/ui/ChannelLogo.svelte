<script lang="ts" module>
  // Dark logos by address, so the list and the guide measure each one once.
  const plates = $state<Record<string, boolean>>({});
</script>

<script lang="ts">
  import { engineUrl } from '../api/client';
  import type { LiveChannel } from '../api/livetv';
  import { logoNeedsPlate } from '../logo-tone';

  // The logo of a channel on its tile; a dark one gets a light plate. A channel without a logo shows its number in a colour of its own.
  let { channel: c, big = false }: { channel: Pick<LiveChannel, 'id' | 'name' | 'number' | 'logoUrl'>; big?: boolean } = $props();
  const src = $derived(c.logoUrl ? engineUrl(c.logoUrl) : '');
  let broken = $state('');
  const sign = $derived(c.number && c.number.length < 4 ? c.number : Array.from(c.name)[0]);
  const hue = $derived(Array.from(c.name).reduce((h, x) => (h * 31 + (x.codePointAt(0) ?? 0)) % 360, 7));
</script>

{#if src && broken !== src}
  <span class="mark s-c" class:big class:plate={plates[src]}><img {src} alt="" loading="lazy" decoding="async" crossorigin="anonymous" onload={(e) => { if (!(src in plates)) plates[src] = logoNeedsPlate(e.currentTarget as HTMLImageElement); }} onerror={() => (broken = src)} /></span>
{:else}
  <span class="mark s-c" class:big style:background="hsl({hue} 45% 38%)">{sign}</span>
{/if}

<style>
  .mark {
    --r: var(--r-s);

    flex: none;
    display: grid;
    place-items: center;
    width: var(--p-28);
    height: var(--p-28);
    overflow: hidden;
    background: var(--color-surface-control);
    color: var(--color-text-on-glass);
    font-size: var(--p-13);
    font-weight: 700;
    letter-spacing: 0;
  }

  .big {
    --r: var(--r-row);

    width: var(--p-52);
    height: var(--p-52);
    font-size: var(--p-20);
  }

  .plate {
    background: var(--color-text-on-glass);
  }

  .mark img {
    display: block;
    width: 78%;
    height: 78%;
    object-fit: contain;
  }
</style>
