<script lang="ts">
  import { v1 } from '../api/client';
  import { errorText } from '../api/error-text';
  import type { RequestRow } from '../api/types';
  import { t } from '../i18n';
  import { ask } from '../parts/ask';
  import Row from '../parts/Row.svelte';
  import Sheet from '../parts/Sheet.svelte';
  import { deletedText, removeSeasons, seasonName } from '../requests';

  // What goes: only the request, or its files too (Radarr or Sonarr delete them), or one season of a series with its files.
  // The files belong to the hidden feature `wish-cleanup` (the server names it only when it may delete files at all): whoever opens this sheet asks for that first. `done` gets true when the request is gone, and what to say.
  let { request, done, close }: { request: RequestRow; done: (gone: boolean, word: string) => void; close: () => void } = $props();
  const seasons = $derived(request.seasons.map((s) => s.season).sort((a, b) => a - b));
  let sending = $state(false);
  let problem = $state('');

  async function run(what: () => Promise<{ requestRemoved: boolean; deleted?: boolean }>) {
    if (sending) return;
    sending = true;
    problem = '';
    try {
      const r = await what();
      done(r.requestRemoved, deletedText(r));
      close();
    } catch (e) {
      problem = errorText(e);
      sending = false;
    }
  }
  const plain = () => run(() => v1.withdraw(request.id).then(() => ({ requestRemoved: true })));
  async function files(only?: number) {
    if (await ask(t('Dateien wirklich löschen?'), t('Löschen'), { text: t('Das lässt sich nicht rückgängig machen.') })) await run(() => v1.deleteWithFiles(request.id, only === undefined ? undefined : removeSeasons(seasons, [only])));
  }
</script>

<Sheet title={t('Was soll weg?')} {close}>
  <Row n="requests" title={t('Nur die Anfrage')} sub={t('Dateien bleiben liegen')} disabled={sending} onclick={plain} />
  <Row n="trash" title={t('Anfrage und Dateien')} disabled={sending} onclick={() => files()} />
  {#if seasons.length > 1}{#each seasons as s (s)}<Row n="series" title={t('Nur {season}', { season: seasonName(s) })} disabled={sending} onclick={() => files(s)} />{/each}{/if}
  {#if problem}<p class="s-say bad" role="alert">{problem}</p>{/if}
  {#snippet end()}<button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>{/snippet}
</Sheet>

<style>
  .bad {
    color: var(--color-status-error);
  }
</style>
