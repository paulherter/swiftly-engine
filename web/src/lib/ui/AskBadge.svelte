<script lang="ts">
  import Sign from '../parts/Sign.svelte';
  import { type Mark, TONES } from '../requests';

  // The sign in the corner of what is not on the server: where its request stands, or a plus.
  let { mark }: { mark: Mark | null } = $props();
</script>

<span class="s-badge s-c">{#if mark}<i style:--dot={TONES[mark.tone]}></i>{mark.text}{:else}<Sign n="plus" />{/if}</span>

<style>
  .s-badge {
    white-space: nowrap;
  }

  /* The longest word ("fehlgeschlagen") fits the tile of a phone. */
  @media (max-width: 759px) {
    .s-badge {
      top: var(--p-5);
      right: var(--p-5);
      gap: var(--p-4);
      padding: 0 var(--p-5);
      font-size: var(--p-12);
    }
  }
</style>
