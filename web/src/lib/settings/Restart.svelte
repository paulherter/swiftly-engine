<script lang="ts">
  // The server goes down and comes back: until then there is nothing to press. Opened with waitForRestart() (restart.ts).
  import { onMount } from 'svelte';
  import { v1 } from '../api/client';
  import { t } from '../i18n';
  import Btn from '../parts/Btn.svelte';
  import State from '../parts/State.svelte';
  /** `long`: after this time it is said. A server that somebody has to start by hand does not come back alone. */
  let { before, long: LONG = 120_000, done }: { before: number; long?: number; done: () => void } = $props();
  let dlg: HTMLDialogElement;
  let long = $state(false);
  onMount(() => {
    dlg.showModal();
    let gone = false;
    const start = Date.now();
    void (async () => {
      while (!gone) {
        await new Promise((r) => setTimeout(r, 1000));
        // The start time tells the server that came back from the one that has not gone down yet.
        const at = await v1.system().then((s) => s.startedAt, () => before);
        if (gone) return;
        if (at !== before) return done();
        long = Date.now() - start > LONG;
      }
    })();
    return () => {
      gone = true;
      dlg.close();
    };
  });
</script>

<dialog bind:this={dlg} aria-label={t('Der Server startet neu')} oncancel={(e) => e.preventDefault()}>
  {#if long}
    <State n="warn" title={t('Server antwortet nicht')} text={t('Läuft er noch, oder hängt das WLAN?')} alert>{#snippet ways()}<Btn n="reload" compact onclick={() => location.reload()}>{t('Nochmal')}</Btn>{/snippet}</State>
  {:else}<div class="wait" role="status"><i class="s-spin"></i>{t('Der Server startet neu')}</div>{/if}
</dialog>

<style>
  dialog {
    position: fixed;
    inset: 0;
    display: grid;
    place-content: center;
    width: 100%;
    max-width: none;
    height: 100%;
    max-height: none;
    padding: 0;
    border: 0;
    background: var(--color-surface-base);
    color: var(--color-text-primary);
    outline: 0;
  }

  .wait {
    display: grid;
    justify-items: center;
    gap: var(--p-20);
    font-size: var(--p-17);
    font-weight: 600;
  }
</style>
