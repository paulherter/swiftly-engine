<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { ErrorNumber } from '../api/core';
  import ErrorCode from './ErrorCode.svelte';
  // A group of settings rows under a small name, a line of help below it where one is needed.
  let { title, foot, number, children }: { title?: string; foot?: string; /** of what failed in here, `E512` */ number?: ErrorNumber; children: Snippet } = $props();
</script>

<section class="s-cells">{#if title}<h3>{title}</h3>{/if}<div class="s-card s-c">{@render children()}</div>{#if foot}<p>{foot}</p>{/if}{#if number}<p><ErrorCode {number} /></p>{/if}</section>
