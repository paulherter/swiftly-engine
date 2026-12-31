<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { ErrorNumber } from '../api/core';
  import ErrorCode from './ErrorCode.svelte';
  import Sign, { type SignName } from './Sign.svelte';
  // A page or a list with nothing to show: disc, title, a line, the ways on.
  let { n, title, text, number, ways, alert = false }: { n: SignName; title: string; text?: string; /** of the error, `E512` */ number?: ErrorNumber; ways?: Snippet; alert?: boolean } = $props();
</script>

<div class="s-state s-page" role={alert ? 'alert' : 'status'}><span class="s-disc"><Sign {n} /></span><h2>{title}</h2>{#if text}<p>{text}</p>{/if}<ErrorCode {number} />{#if ways}<div class="s-ways">{@render ways()}</div>{/if}</div>
