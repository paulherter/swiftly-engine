<script lang="ts">
  // "Gesucht": every album Soulseek or Usenet works on, with where it stands, a retry and a remove.
  import { untrack } from 'svelte';
  import { admin, type WantedRow } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { settle, loading, type Load } from '#lib/state/load';
  import StateView from '#lib/ui/StateView.svelte';
  import { t } from '#lib/i18n';

  type Wanted = WantedRow & { usenet?: boolean };
  let view = $state<Load<Wanted[]>>(loading);
  let busy = $state<Record<string, boolean>>({});
  let askRemove = $state('');
  let note = $state('');

  async function every(): Promise<Wanted[]> {
    const [slskd, more] = await Promise.all([admin.wanted(), admin.usenetWanted()]);
    // Wanted ones first, the next try on top.
    return [...slskd, ...more.map((w) => ({ ...w, usenet: true }))].sort((a, b) => Number(a.stage !== 'wanted') - Number(b.stage !== 'wanted') || (a.nextAttemptAt ?? 0) - (b.nextAttemptAt ?? 0));
  }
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

  /** A reason that names the service: `sabnzbd_unreachable`. */
  function service(r: string): string {
    const m = /^(slskd|prowlarr|sabnzbd)_(unreachable|busy|refused|error)$/.exec(r);
    if (!m) return '';
    const name = { slskd: 'slskd', prowlarr: 'Prowlarr', sabnzbd: 'SABnzbd' }[m[1]!];
    return ({ unreachable: t('{name} antwortet nicht', { name: name! }), busy: t('{name} ist ausgelastet', { name: name! }), refused: t('{name} lehnt ab', { name: name! }), error: t('{name} meldet einen Fehler', { name: name! }) })[m[2]!]!;
  }
  const USENET = (r: string) =>
    ({
      no_results: t('Im Usenet gibt es das Album nicht'),
      no_match: t('Im Usenet passt nichts zu Album und Format'),
      grab_failed: t('SABnzbd nimmt den Download nicht an')
    })[r];
  const why = (r: string, note: string, viaUsenet?: boolean) =>
    service(r) || (viaUsenet && USENET(r)) || (({
      no_results: t('Soulseek hat nichts gefunden'),
      no_match: t('Nur langsame oder pausierte Nutzer hatten es'),
      no_tracklist: t('MusicBrainz kennt die Titelliste nicht'),
      musicbrainz_down: t('MusicBrainz antwortet nicht'),
      grab_failed: t('Die Nutzer sind offline oder lehnen ab'),
      import_failed: t('Übernehmen hat nicht geklappt'),
      download_failed: t('Der Download hat nicht geklappt'),
      quarantined: t('Der Download liegt in der Quarantäne'),
      stalled: t('Der Download kam nicht voran'),
      still_loading: t('Der alte Download läuft noch, erst danach geht es weiter'),
      lost: t('Der Download ist in SABnzbd verschwunden'),
      order_lost: t('Der Download kam nicht an'),
      order_unclear: t('SABnzbd zeigt den Download doppelt, sieh dort nach'),
      import_waits: t('Übernehmen klappt noch nicht, gleich noch mal'),
      queued: t('In der Warteschlange'),
      ordering: t('Wird geladen'),
      downloading: t('Wird geladen'),
      imported: t('In der Mediathek')
    })[r] ?? (note || r));
  const stage = (s: WantedRow['stage']) => ({ wanted: t('Gesucht'), downloading: t('Lädt'), imported: t('Fertig') })[s];
  function next(ms: number): string {
    const d = ms - Date.now();
    if (d <= 60_000) return t('Gleich');
    const m = Math.round(d / 60_000);
    if (m < 90) return t('In {n} Min.', { n: m });
    const h = Math.round(m / 60);
    return h < 36 ? t('In {n} Std.', { n: h }) : t('In {n} Tagen', { n: Math.round(h / 24) });
  }

  const detail = (w: Wanted) =>
    [why(w.reason, w.note, w.usenet), w.stage === 'wanted' && w.attempts > 0 ? t('{n}. Versuch', { n: w.attempts }) : '', w.stage === 'wanted' && w.nextAttemptAt ? next(w.nextAttemptAt) : ''].filter(Boolean).join(' · ');

  async function act(id: string, run: () => Promise<unknown>) {
    if (busy[id]) return;
    busy[id] = true;
    note = '';
    try {
      await run();
      askRemove = '';
      await refresh();
    } catch (e) {
      note = errorText(e);
    }
    busy[id] = false;
  }
</script>

<h2 class="ad-sec">{t('Gesucht')}</h2>
{#if view.kind !== 'ready'}
  <StateView state={view} retry={load}>
    {#snippet skeleton()}<div class="ad-group"><div class="ad-skel"></div><div class="ad-skel"></div></div>{/snippet}
    {#snippet empty()}
      <div class="ad-group"><div class="pg-none">{t('Nichts gesucht')}</div></div>
    {/snippet}
  </StateView>
{:else}
  <div class="ad-in">
    <div class="ad-group">
      {#each view.data as w (`${w.usenet}${w.requestId}`)}
        <div class="ad-row two wrap">
          <div class="tx">
            <b class="ad-wrap">{w.title}{w.artist ? ` · ${w.artist}` : ''}</b>
            <span class="ad-wrap">{detail(w)}</span>
          </div>
          <div class="ra">
          <span class="ad-chip" class:off={w.stage === 'imported'}>{stage(w.stage)}</span>
          {#if w.stage === 'wanted'}
            <button class="ad-btn" aria-label={t('{name} jetzt noch mal suchen', { name: w.title })} disabled={busy[w.requestId]} onclick={() => act(w.requestId, () => admin.wantedRetry(w.requestId))}>{t('Jetzt suchen')}</button>
          {/if}
          {#if w.stage !== 'imported'}
            {#if askRemove === w.requestId}
              <button class="ad-btn danger" aria-label={t('{name} wirklich entfernen', { name: w.title })} disabled={busy[w.requestId]} onclick={() => act(w.requestId, () => admin.wantedCancel(w.requestId))}>{t('Wirklich?')}</button>
            {:else}
              <button class="ad-btn" aria-label={t('{name} entfernen', { name: w.title })} onclick={() => (askRemove = w.requestId)}>{t('Entfernen')}</button>
            {/if}
          {/if}
          </div>
        </div>
      {/each}
    </div>
    {#if note}<p class="ad-foot ad-err" role="alert">{note}</p>{/if}
    <p class="ad-foot">{t('Nichts gefunden: neuer Versuch nach 30 Minuten, dann seltener, höchstens einmal am Tag.')}</p>
  </div>
{/if}
