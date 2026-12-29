<script lang="ts">
  import { resolve } from '$app/paths';
  import { imageUrl } from '../api/client';
  import type { CastEntry } from '../detail-rules';
  import { t } from '../i18n';
  import Sign from '../parts/Sign.svelte';
  import { poster } from '../ui/poster';

  // Round pictures with name and part, for a rail or a grid.
  let { people }: { people: CastEntry[] } = $props();
  let none = $state<Record<string, boolean>>({});
</script>

{#each people as p (p.key)}
  <a class="folk s-press" href={p.outside ? resolve('/requests/person/[id]', { id: p.id }) : resolve('/person/[id]', { id: p.id })}>
    <span class="face" use:poster={{ path: p.outside ? p.profile : null, size: 'person' }}>{#if p.imageTag && !none[p.id]}<img src={imageUrl(p.id, 'primary', 200, p.imageTag)} alt="" loading="lazy" decoding="async" onerror={() => (none[p.id] = true)} />{:else}<Sign n="person" />{/if}</span>
    <b>{p.name}</b>{#if p.kind}<small>{p.role ?? t(p.kind.toLowerCase() === 'director' ? 'Regie' : 'Darsteller')}</small>{/if}
  </a>
{/each}

<style>
  .folk {
    --s: var(--p-32);

    display: grid;
    flex: none;
    align-content: start;
    justify-items: center;
    width: var(--p-88);
    font-size: var(--p-13);
    line-height: var(--p-16);
    text-align: center;
  }

  span {
    display: grid;
    place-items: center;
    width: var(--p-88);
    height: var(--p-88);
    margin-bottom: var(--p-8);
    overflow: hidden;
    border-radius: 50%;
    background: var(--white-8);
    color: var(--color-text-tertiary);
  }

  /* A picture from outside lies over the round itself (ui/poster.ts); then the sign goes. */
  .face {
    background-position: center;
    background-size: cover;
  }

  .face:global(.has-art) > :global(*) {
    display: none;
  }

  img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }

  b,
  small {
    display: -webkit-box;
    width: 100%;
    overflow: hidden;
    font-size: var(--p-13);
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow-wrap: anywhere;
  }

  b {
    font-weight: 500;
  }

  small {
    margin-top: var(--p-3);
    color: var(--color-text-tertiary);
  }
</style>
