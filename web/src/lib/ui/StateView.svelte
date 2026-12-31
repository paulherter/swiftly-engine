<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { Load } from '../state/load';
  import State from '../parts/State.svelte';
  import Btn from '../parts/Btn.svelte';
  import { resolve } from '$app/paths';
  import { page } from '$app/state';
  import { inMusic } from '../nav.svelte';
  import { t } from '../i18n';
  import { awayText, awayTitle } from '../state/starting.svelte';

  // Renders every state of a screen except `ready`, which the page draws itself. The states of a whole page stand in its middle.
  let { state, retry, skeleton, empty }: { state: Exclude<Load<unknown>, { kind: 'ready' }>; retry: () => void; skeleton?: Snippet; empty?: Snippet } = $props();
</script>

{#snippet again()}<Btn compact n="reload" onclick={retry}>{t('Nochmal versuchen')}</Btn>{/snippet}
{#snippet home()}<Btn compact n="home" href={inMusic() ? resolve('/music') : resolve('/')}>{t('Zur Startseite')}</Btn>{/snippet}
{#snippet fresh()}<Btn kind="side" compact n="reload" onclick={retry}>{t('Aktualisieren')}</Btn>{/snippet}

{#if state.kind === 'loading'}
  <div aria-busy="true" aria-live="polite">{@render skeleton?.()}</div>
{:else if state.kind === 'empty' && empty}
  {@render empty()}
{:else}
  <div class="s-page sv" class:whole={page.route.id === '/item/[id]'}>
    {#if state.kind === 'offline'}<State n="nowifi" title={awayTitle()} text={awayText()} ways={again} alert />
    {:else if state.kind === 'error' && state.missing}<State n={inMusic() ? 'music' : 'film'} title={t('Das gibt es nicht mehr')} text={page.route.id === '/item/[id]' ? t('Der Titel liegt nicht mehr auf dem Server.') : undefined} number={state.number} ways={home} alert />
    {:else if state.kind === 'error'}<State n="warn" title={t('Das hat nicht geklappt')} text={state.message === t('Das hat nicht geklappt. Versuch es noch mal.') ? undefined : state.message} number={state.number} ways={again} alert />
    {:else}<State n="tray" title={t('Hier ist noch nichts')} ways={fresh} />{/if}
  </div>
{/if}

<style>
  .sv {
    display: grid;
    min-height: calc(100dvh - var(--p-240));
    place-content: center;
  }

  /* A page without a heading has the whole height. */
  .sv.whole {
    min-height: 100dvh;
  }
</style>
