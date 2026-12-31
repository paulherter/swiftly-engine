<script lang="ts">
  import { v1 } from '../api/client';
  import type { RequestRow } from '../api/types';
  import { t } from '../i18n';
  import Area from '../parts/Area.svelte';
  import Lab from '../parts/Lab.svelte';
  import Row from '../parts/Row.svelte';
  import Sheet from '../parts/Sheet.svelte';
  import { cleanReason, REASON_MAX } from '../requests';
  import { session } from '../state/session.svelte';

  // A manager declines a waiting request and may say why; the person who asked sees the words. An admin can also block the title.
  // Music brings its own way to decline (`decline`) and has no blocked titles.
  type Props = { close: () => void } & ({ request: RequestRow; done: (row: RequestRow, blocked: boolean) => void; decline?: undefined } | { decline: (reason?: string) => Promise<void>; request?: undefined; done?: undefined });
  let { request, done, decline, close }: Props = $props();
  let reason = $state('');
  let block = $state(false);
  let sending = $state(false);
  let problem = $state('');
  const isAdmin = $derived(session.user?.isAdmin === true);

  async function send() {
    if (sending) return;
    sending = true;
    problem = '';
    try {
      const b = isAdmin && block;
      if (decline) await decline(cleanReason(reason));
      else if (request) done?.(await v1.decline(request.id, cleanReason(reason), b), b);
      close();
    } catch {
      problem = t('Das hat nicht geklappt. Versuch es noch mal.');
      sending = false;
    }
  }
</script>

<Sheet title={t('Ablehnen')} {close}>
  <Lab name={t('Grund')}><Area label={t('Grund')} placeholder={t('Kann leer bleiben')} maxlength={REASON_MAX} bind:value={reason} /></Lab>
  {#if isAdmin && !decline}<Row kind="switch" title={t('Titel sperren')} on={block} onclick={() => (block = !block)} />{/if}
  {#if problem}<p class="s-say bad" role="alert">{problem}</p>{/if}
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="button" class="s-warn" aria-busy={sending} disabled={sending} onclick={send}>{t('Ablehnen')}</button>
  {/snippet}
</Sheet>

<style>
  .bad {
    color: var(--color-status-error);
  }
</style>
