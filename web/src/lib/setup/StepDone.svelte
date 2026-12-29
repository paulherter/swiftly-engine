<script lang="ts">
  import { ApiError, v1 } from '#lib/api/client';
  import Btn from '#lib/parts/Btn.svelte';
  import { t } from '#lib/i18n';

  let { done }: { done: () => void } = $props();
  type Fin = { kind: 'idle' } | { kind: 'busy' } | { kind: 'failed'; message: string };
  let fin = $state<Fin>({ kind: 'idle' });
  async function go() {
    if (fin.kind === 'busy') return;
    fin = { kind: 'busy' };
    try {
      await v1.complete();
      done();
    } catch (e) {
      fin = { kind: 'failed', message: e instanceof ApiError && e.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : t('Das hat nicht geklappt. Versuch es gleich noch mal.') };
    }
  }
</script>

<p class="gate-say big">{t('Swiftly liest deine Mediathek. Das läuft im Hintergrund weiter.')}</p>
{#if fin.kind === 'failed'}<p class="s-err" role="alert">{fin.message}</p>{/if}
<Btn n="right" busy={fin.kind === 'busy'} onclick={go}>{t('Zu Swiftly')}</Btn>
