<script lang="ts">
  // The head of every administration page: the title, an optional way back and state, and the one main action (a filled
  // .prim button). A phone gives the action its own full line under the title.
  import type { Snippet } from 'svelte';
  import Icon from '#lib/ui/Icon.svelte';
  import './admin.css';
  import './pages.css';
  import './window.css';

  let { title, back, state, action }: { title: string; back?: { href: string; label: string }; state?: Snippet; action?: Snippet } = $props();
</script>

<header class="pg-head">
  <div class="pg-title">
    {#if back}<a class="pg-back" href={back.href} aria-label={back.label}><Icon name="caret-left" role="action" /></a>{/if}
    <h1 class="ad-title ad-wrap">{title}</h1>
    {@render state?.()}
  </div>
  {@render action?.()}
</header>
