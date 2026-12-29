<script lang="ts">
  import './gate.css';
  import type { Snippet } from 'svelte';
  import { asset } from '$app/paths';
  import Glow from '../ui/Glow.svelte';
  import Round from '../parts/Round.svelte';
  import { t } from '../i18n';

  // The frame of every page before the pages. `head` stands in for the mark (a face, a sign); without `title` the children stand alone in
  // the middle (a state). `at` names the page inside, so the next one fades in.
  let { title, head, back, wide = false, at = '', busy = false, children }: { title?: string; head?: Snippet; back?: () => void; wide?: boolean; at?: string; busy?: boolean; children?: Snippet } = $props();
</script>

<main class="gate s-page" aria-busy={busy || undefined}>
  <Glow hue={182} />
  {#if back}<div class="s-top"><Round n="left" label={t('Zurück')} onclick={back} /></div>{/if}
  {#key at}
    {#if title === undefined}{@render children?.()}
    {:else}
      <div class="gate-box" class:wide>
        <div class="gate-slot">{#if head}{@render head()}{:else}<img class="gate-logo" src={asset('engine.svg')} alt="Swiftly Engine" />{/if}</div>
        {#if title}<h1>{title}</h1>{/if}
        {@render children?.()}
      </div>
    {/if}
  {/key}
</main>
