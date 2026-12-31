<script lang="ts">
  // The link of an invited person, as a code and as an address. It is shown once.
  import { inviteLink, onlyAtHome, type Invite } from '../api/invite';
  import { lang, t } from '../i18n';
  import Sheet from '../parts/Sheet.svelte';
  import { toast } from '../parts/toast';
  import { qrPath } from '../qr';
  let { invite, close }: { invite: Invite; close: () => void } = $props();
  const link = $derived(inviteLink(invite.token));
  const qr = $derived(qrPath(link));
  let box: HTMLElement;
  async function copy() {
    try {
      await navigator.clipboard.writeText(link);
      toast(t('Kopiert'), 'copy');
    } catch {
      // No clipboard on plain http: the address is marked, so it can be copied by hand.
      getSelection()?.selectAllChildren(box);
    }
  }
</script>

<Sheet title={t('{name} einladen', { name: invite.userName })} {close}>
  <svg class="qr s-c" viewBox="-2 -2 {qr.size + 4} {qr.size + 4}" role="img" aria-label={t('QR-Code mit dem Einladungslink')} shape-rendering="crispEdges"><path d={qr.path} /></svg>
  <div class="addr s-c" bind:this={box}>{link}</div>
  <p class="s-say s-small">{t('Gilt bis {date}, einmal benutzbar.', { date: new Date(invite.expiresAt).toLocaleDateString(lang, { day: 'numeric', month: 'long' }) })}</p>
  {#if onlyAtHome(location.hostname)}<p class="s-say s-small">{t('Dieser Link geht nur bei dir zu Hause. Für unterwegs öffne Swiftly über deine Adresse von außen und lade von dort ein.')}</p>{/if}
  {#snippet end()}
    <button type="button" onclick={() => void copy()}>{t('Link kopieren')}</button>
    <button type="button" onclick={close}>{t('Fertig')}</button>
  {/snippet}
</Sheet>

<style>
  .qr {
    --r: var(--r-l);

    display: block;
    width: var(--p-196);
    margin: var(--p-4) auto var(--p-16);
    background: var(--color-primary-fill);
    fill: var(--color-surface-base);
  }

  .addr {
    --r: var(--r-row);

    margin: 0 var(--p-20) var(--p-16);
    padding: var(--p-12) var(--p-14);
    background: var(--color-surface-raised);
    font-size: var(--p-13);
    line-height: var(--p-18);
    color: var(--color-text-secondary);
    overflow-wrap: anywhere;
    user-select: all;
  }
</style>
