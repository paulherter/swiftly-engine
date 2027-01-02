<script lang="ts">
  import { ApiError, v1 } from '#lib/api/client';
  import { admin } from '#lib/api/admin';
  import Btn from '#lib/parts/Btn.svelte';
  import Field from '#lib/parts/Field.svelte';
  import Lab from '#lib/parts/Lab.svelte';
  import { place } from '#lib/settings/place.svelte';
  import { t } from '#lib/i18n';
  import { onMount } from 'svelte';

  let { reading, done }: { reading: boolean; done: () => void } = $props();
  type Fin = { kind: 'idle' } | { kind: 'busy' } | { kind: 'failed'; message: string };
  let fin = $state<Fin>({ kind: 'idle' });
  // What the server is called, as in Settings > System. An empty field leaves it as it is.
  let name = $state('');
  let asking = $state(true);
  let called = '';
  onMount(() => {
    void admin.server().then((s) => {
      called = s.name;
      name = s.suggestedName ?? s.name;
    }, () => {}).finally(() => (asking = false));
  });
  async function go(e: SubmitEvent) {
    e.preventDefault();
    if (fin.kind === 'busy' || asking) return;
    fin = { kind: 'busy' };
    try {
      const typed = name.trim();
      if (typed && typed !== called) called = place.server = (await admin.renameServer(typed)).name;
      await v1.complete();
      done();
    } catch (e) {
      fin = { kind: 'failed', message: e instanceof ApiError && e.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : t('Das hat nicht geklappt. Versuch es gleich noch mal.') };
    }
  }
</script>

{#if reading}<p class="gate-say big">{t('Swiftly liest deine Mediathek. Das läuft im Hintergrund weiter.')}</p>{/if}
<form class="gate-form" onsubmit={go}>
  <Lab name={t('Name des Servers')}><Field label={t('Name des Servers')} placeholder={t('Pauls Kiste')} maxlength={64} autocomplete="off" enterkeyhint="go" disabled={asking} bind:value={name} /></Lab>
  {#if fin.kind === 'failed'}<p class="s-err" role="alert">{fin.message}</p>{/if}
  <Btn type="submit" class="s-send" n="right" busy={fin.kind === 'busy'} disabled={asking}>{t('Zu Swiftly')}</Btn>
</form>
