<script lang="ts">
  import { v1 } from '../../api/client';
  import { errorText } from '../../api/error-text';
  import type { MissingSongs } from '../../api/playlists';
  import { t } from '../../i18n';
  import Btn from '../../parts/Btn.svelte';
  import { toast } from '../../parts/toast';
  import { groupWord, sureToCancel } from '../../song-file';

  // Over the songs of a playlist from a file: how many are missing, and the one button that asks for all of them.
  let { playlist, missing, changed }: { playlist: string; missing: MissingSongs; changed: () => Promise<void> } = $props();
  let busy = $state(false);
  const group = $derived(missing.group);
  const open = $derived(group && group.state !== 'declined' && group.waiting + group.coming > 0);
  /** Songs nobody asked for, and those that were not found. */
  const left = $derived(missing.songs.filter((s) => s.state !== 'waiting' && s.state !== 'coming').length);
  async function run(what: () => Promise<unknown>) {
    if (busy) return;
    busy = true;
    try {
      await what();
      await changed();
    } catch (e) {
      void toast(errorText(e), 'warn');
    } finally {
      busy = false;
    }
  }
  const cancel = async () => { if (group && (await sureToCancel(group))) await run(() => v1.cancelGroup(group.id)); };
</script>

<div class="gone">
  <strong>{missing.songs.length === 1 ? t('1 Song fehlt') : t('{n} Songs fehlen', { n: missing.songs.length })}{#if group && open}<small>{group.state === 'running' && !group.held ? t('Angefragt') : groupWord(group).text}</small>{/if}</strong>
  {#if open && group?.mayCancel}<Btn kind="side" compact {busy} onclick={cancel}>{t('Zurückziehen')}</Btn>
  {:else if left && missing.mayRequest}<Btn kind="side" compact {busy} onclick={() => run(() => v1.requestMissing(playlist))}>{t('Fehlende anfragen')}</Btn>{/if}
</div>

<style>
  .gone {
    display: flex;
    align-items: center;
    gap: var(--space-3);
    min-height: var(--size-tap);
    /* closer to its songs than two parts of a page stand */
    margin-bottom: calc(var(--space-2) - var(--space-rail));
  }

  .gone > strong {
    flex: 1;
    min-width: 0;
    font-size: var(--p-15);
    font-weight: 600;
  }

  small {
    display: block;
    font-size: var(--p-13);
    font-weight: 400;
    color: var(--color-text-secondary);
  }
</style>
