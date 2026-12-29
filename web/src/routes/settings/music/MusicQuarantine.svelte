<script lang="ts">
  // "Quarantäne": downloads that did not pass the check after the download. The admin decides: it is the album after all, or away.
  import { untrack } from 'svelte';
  import { admin, type QuarantineRow } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { settle, loading, type Load } from '#lib/state/load';
  import StateView from '#lib/ui/StateView.svelte';
  import { t } from '#lib/i18n';

  type Kept = QuarantineRow & { usenet?: boolean };
  let view = $state<Load<Kept[]>>(loading);
  let busy = $state<Record<string, boolean>>({});
  let askDelete = $state('');
  let note = $state('');

  async function every(): Promise<Kept[]> {
    const [slskd, more] = await Promise.all([admin.quarantine(), admin.usenetQuarantine()]);
    return [...slskd, ...more.map((q) => ({ ...q, usenet: true }))].sort((a, b) => b.at - a.at);
  }
  const release = (q: Kept) => (q.usenet ? admin.usenetQuarantineRelease(q.id) : admin.quarantineRelease(q.id));
  const remove = (q: Kept) => (q.usenet ? admin.usenetQuarantineDelete(q.id) : admin.quarantineDelete(q.id));
  async function load() {
    view = loading;
    await refresh();
  }
  async function refresh() {
    view = await settle(every, (l) => l.length === 0);
  }
  $effect(() => {
    untrack(() => void load());
  });

  const why = (r: string, note: string) =>
    ({
      unreadable: t('Eine Datei lässt sich nicht lesen'),
      wrong_count: t('Falsche Anzahl Titel'),
      too_short: t('Zu kurz'),
      fake_format: t('Kein echtes FLAC (steckt in einem anderen Format)'),
      wrong_length: t('Die Länge passt nicht zum Album'),
      wrong_album: t('Die Tags gehören zu einem anderen Album'),
      wrong_track: t('Die Tags gehören zu einem anderen Titel'),
      replaced_by_flac: t('Ersetzt durch FLAC (alte Dateien, bis die neuen in der Mediathek sind)')
    })[r] ?? (note || r);
  const day = (ms: number) => new Date(ms).toLocaleDateString(undefined, { day: 'numeric', month: 'short' });

  async function act(id: string, run: () => Promise<unknown>) {
    if (busy[id]) return;
    busy[id] = true;
    note = '';
    try {
      await run();
      askDelete = '';
      await refresh();
    } catch (e) {
      note = errorText(e);
    }
    busy[id] = false;
  }
</script>

<h2 class="ad-sec">{t('Quarantäne')}</h2>
{#if view.kind !== 'ready'}
  <StateView state={view} retry={load}>
    {#snippet skeleton()}<div class="ad-group"><div class="ad-skel"></div></div>{/snippet}
    {#snippet empty()}
      <div class="ad-group"><div class="pg-none">{t('Was nach dem Download nicht zum Album passt, landet hier statt in deiner Mediathek.')}</div></div>
    {/snippet}
  </StateView>
{:else}
  <div class="ad-in">
    <div class="ad-group">
      {#each view.data as q (`${q.usenet}${q.id}`)}
        <div class="ad-row two wrap">
          <div class="tx">
            <b class="ad-wrap">{q.title}{q.artist ? ` · ${q.artist}` : ''}</b>
            <span class="ad-wrap">{why(q.reason, q.note)} · {t('{n} Dateien', { n: q.files })} · {day(q.at)}{q.user ? ` · ${q.user}` : ''}</span>
          </div>
          <div class="ra">
          <button class="ad-btn" aria-label={t('{name} doch übernehmen', { name: q.title })} disabled={busy[q.id]} onclick={() => act(q.id, () => release(q))}>{t('Übernehmen')}</button>
          {#if askDelete === q.id}
            <button class="ad-btn danger" aria-label={t('{name} wirklich löschen', { name: q.title })} disabled={busy[q.id]} onclick={() => act(q.id, () => remove(q))}>{t('Wirklich?')}</button>
          {:else}
            <button class="ad-btn" aria-label={t('{name} löschen', { name: q.title })} onclick={() => (askDelete = q.id)}>{t('Löschen')}</button>
          {/if}
          </div>
        </div>
      {/each}
    </div>
    {#if note}<p class="ad-foot ad-err" role="alert">{note}</p>{/if}
    <p class="ad-foot">{t('„Löschen“ wirft die Dateien weg.')}</p>
  </div>
{/if}
