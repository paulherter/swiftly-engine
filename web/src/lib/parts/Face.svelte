<script lang="ts">
  import { userImageUrl } from '../api/client';
  // A person's round picture, or the first letter while there is none (`picture` false: none is asked for). `size` is one of the --p-N steps.
  let { name, id, size = 32, picture }: { name: string; id?: string; size?: number; picture: boolean | undefined } = $props();
  let state = $state<'wait' | 'in' | 'no'>('wait');
</script>

<span class="s-face" style="

--f: var(--p-{size})">{name.slice(0, 1).toUpperCase()}{#if id && picture && state !== 'no'}<img src={userImageUrl(id)} alt="" decoding="async" class:in={state === 'in'} onload={() => (state = 'in')} onerror={() => (state = 'no')} />{/if}</span>
