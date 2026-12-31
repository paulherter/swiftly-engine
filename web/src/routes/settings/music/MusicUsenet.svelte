<script lang="ts">
  // Usenet (Prowlarr finds, SABnzbd loads): the connection of the second music downloader. The saved keys never come back, only masked.
  import { onMount } from 'svelte';
  import { admin, type UsenetProblem, type UsenetView } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { numberOf, type ErrorNumber } from '#lib/api/core';
  import ErrorCode from '#lib/parts/ErrorCode.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import Icon from '#lib/ui/Icon.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import Toggle from '#lib/ui/Toggle.svelte';
  import { t } from '#lib/i18n';

  const FORMATS = ['flac', 'mp3'];

  let view = $state<Load<UsenetView | null>>(loading);
  let prowlarrUrl = $state('');
  let prowlarrKey = $state('');
  let sabUrl = $state('');
  let sabKey = $state('');
  let dir = $state('');
  let category = $state('');
  let formats = $state<string[]>([...FORMATS]);
  let tries = $state(3);
  let enabled = $state(true);
  let saved = $state<UsenetView | null>(null);
  let busy = $state(false);
  let testing = $state(false);
  let msg = $state<{ bad: boolean; text: string; number?: ErrorNumber } | null>(null);
  // What is wrong with the saved connection, one short line for each service.
  let trouble = $state<string[]>([]);
  let confirmDrop = $state(false);
  // The form opens on demand; the page shows one row with the state.
  let open = $state(false);

  const problem = (name: string, p?: UsenetProblem | null) =>
    p === 'bad_key' ? t('{name} lehnt den Schlüssel ab.', { name }) : p === 'unreachable' ? t('{name} antwortet nicht.', { name }) : p ? t('{name} meldet einen Fehler.', { name }) : '';
  const problems = (v: UsenetView | null) => (v?.enabled ? [problem('Prowlarr', v.prowlarrProblem), problem('SABnzbd', v.sabProblem)].filter(Boolean) : []);

  function fill(v: UsenetView | null) {
    saved = v;
    prowlarrUrl = v?.prowlarrUrl ?? '';
    prowlarrKey = '';
    sabUrl = v?.sabUrl ?? '';
    sabKey = '';
    dir = v?.completeDir ?? '';
    category = v?.category ?? '';
    formats = v?.formats?.length ? [...v.formats] : [...FORMATS];
    tries = v?.afterTries ?? 3;
    enabled = v?.enabled ?? true;
    trouble = problems(v);
  }
  async function load() {
    view = loading;
    view = await settle(() => admin.usenet());
    if (view.kind === 'ready') {
      fill(view.data);
      void look();
    }
  }
  onMount(() => void load());

  /** Asks both services how the saved connection stands: a key that went bad shows before the next album needs it. */
  async function look() {
    const v = saved;
    if (!v?.enabled) return;
    let now: string[];
    try {
      const p = await admin.usenetTest({ prowlarrUrl: v.prowlarrUrl, sabUrl: v.sabUrl, completeDir: v.completeDir });
      now = p.completeDirOk === false ? [t('Den Ordner kann der Server nicht lesen.')] : [];
    } catch (e) {
      now = [errorText(e)];
    }
    if (saved === v) trouble = now;
  }

  const flip = (f: string) => (formats = formats.includes(f) ? formats.filter((x) => x !== f) : [...formats, f]);
  // A saved key counts only for the saved address.
  const same = (a: string, b?: string) => a.trim().replace(/\/+$/, '') === b;
  const keepsProwlarr = $derived(same(prowlarrUrl, saved?.prowlarrUrl));
  const keepsSab = $derived(same(sabUrl, saved?.sabUrl));
  const canTest = $derived(!!prowlarrUrl.trim() && !!sabUrl.trim() && (!!prowlarrKey.trim() || keepsProwlarr) && (!!sabKey.trim() || keepsSab));
  const input = () => ({
    prowlarrUrl: prowlarrUrl.trim(),
    ...(prowlarrKey.trim() ? { prowlarrApiKey: prowlarrKey.trim() } : {}),
    sabUrl: sabUrl.trim(),
    ...(sabKey.trim() ? { sabApiKey: sabKey.trim() } : {})
  });

  async function test() {
    if (testing || !canTest) return;
    testing = true;
    msg = { bad: false, text: t('Wir testen …') };
    try {
      const p = await admin.usenetTest({ ...input(), ...(dir.trim() ? { completeDir: dir.trim() } : {}) });
      const folder = p.completeDirOk === true ? t('Den Ordner kann der Server lesen.') : p.completeDirOk === false ? t('Den Ordner kann der Server nicht lesen.') : '';
      msg = { bad: p.completeDirOk === false, text: `${t('Verbunden · Prowlarr {a}, SABnzbd {b}', { a: p.prowlarr.version, b: p.sabnzbd.version })}. ${folder}`.trim() };
    } catch (e) {
      msg = { bad: true, text: errorText(e), number: numberOf(e) };
    }
    testing = false;
  }

  async function save(ev: SubmitEvent) {
    ev.preventDefault();
    if (busy) return;
    if (!prowlarrUrl.trim() || !sabUrl.trim()) return void (msg = { bad: true, text: t('Trag beide Adressen ein.') });
    if (!canTest) return void (msg = { bad: true, text: saved ? t('Für eine andere Adresse brauchst du auch den Schlüssel.') : t('Trag den API-Schlüssel ein.') });
    if (!dir.trim()) return void (msg = { bad: true, text: t('Trag den Download-Ordner ein.') });
    if (formats.length === 0) return void (msg = { bad: true, text: t('Wähl mindestens ein Format.') });
    busy = true;
    try {
      const v = await admin.usenetSave({
        ...input(),
        completeDir: dir.trim(),
        ...(category.trim() ? { category: category.trim() } : {}),
        // Best first.
        formats: FORMATS.filter((f) => formats.includes(f)),
        afterTries: Math.min(20, Math.max(1, Math.floor(tries || 3))),
        enabled
      });
      view = { kind: 'ready', data: v };
      fill(v);
      msg = { bad: false, text: t('Gespeichert') };
      void look();
    } catch (e) {
      msg = { bad: true, text: errorText(e), number: numberOf(e) };
    }
    busy = false;
  }

  async function drop() {
    if (busy) return;
    busy = true;
    try {
      await admin.usenetDelete();
      view = { kind: 'ready', data: null };
      fill(null);
      msg = { bad: false, text: t('Getrennt') };
    } catch (e) {
      // In the middle of a search it is only switched off.
      await load();
      msg = { bad: true, text: errorText(e), number: numberOf(e) };
    }
    confirmDrop = false;
    busy = false;
  }

  async function runNow() {
    if (busy) return;
    busy = true;
    msg = { bad: false, text: t('Wir suchen …') };
    try {
      const r = await admin.usenetRun();
      trouble = problems(await admin.usenet());
      msg = trouble.length > 0 ? null : { bad: false, text: t('Fertig: {a} gesucht, {b} geholt, {c} übernommen', { a: r.searched, b: r.grabbed, c: r.imported }) };
    } catch (e) {
      msg = { bad: true, text: errorText(e), number: numberOf(e) };
    }
    busy = false;
  }
</script>

<h2 class="ad-sec">{t('Usenet (Prowlarr und SABnzbd)')}</h2>
{#if view.kind !== 'ready'}
  <StateView state={view} retry={load}>
    {#snippet skeleton()}<div class="ad-group"><div class="ad-skel"></div><div class="ad-skel"></div></div>{/snippet}
  </StateView>
{:else}
  {@const on = !!saved?.enabled}
  <div class="ad-in">
    <div class="ad-group">
    <button class="ad-row" type="button" aria-expanded={open} onclick={() => (open = !open)}>
      <span class="ic"><Icon lucide="download" role="row" /></span>
      <div class="tx"><b>{saved && !open ? t('Zugang ändern') : t('Zugang')}</b></div>
      <span class="ad-chip" class:good={on && trouble.length === 0} class:warn={on && trouble.length > 0} class:off={!on}>{!saved ? t('Noch nicht eingerichtet') : !on ? t('Aus') : trouble.length > 0 ? t('Nicht verbunden') : t('Verbunden')}</span>
      <span class="turn" class:open><Icon lucide="chevron-down" role="inline" class="chev" /></span>
    </button>
    {#if open}
    <form class="mf" onsubmit={save}>
      {#if saved}<div class="mf-ev"><span>{t('Usenet an')}</span><Toggle on={enabled} label={t('Usenet an')} change={(x) => (enabled = x)} /></div>{/if}
      <label class="mf-field"><span>{t('Adresse von Prowlarr')}</span>
        <input type="url" inputmode="url" autocapitalize="none" autocomplete="off" spellcheck="false" placeholder="http://prowlarr:9696" bind:value={prowlarrUrl} oninput={() => (msg = null)} />
      </label>
      <label class="mf-field"><span>{t('API-Schlüssel von Prowlarr')}</span>
        <input type="password" autocomplete="off" spellcheck="false" placeholder={keepsProwlarr ? t('Leer lassen, um den alten zu behalten') : t('API-Schlüssel')} bind:value={prowlarrKey} oninput={() => (msg = null)} />
      </label>
      <label class="mf-field"><span>{t('Adresse von SABnzbd')}</span>
        <input type="url" inputmode="url" autocapitalize="none" autocomplete="off" spellcheck="false" placeholder="http://sabnzbd:8080" bind:value={sabUrl} oninput={() => (msg = null)} />
      </label>
      <label class="mf-field"><span>{t('API-Schlüssel von SABnzbd')}</span>
        <input type="password" autocomplete="off" spellcheck="false" placeholder={keepsSab ? t('Leer lassen, um den alten zu behalten') : t('API-Schlüssel')} bind:value={sabKey} oninput={() => (msg = null)} />
      </label>
      <label class="mf-field"><span>{t('Download-Ordner von SABnzbd')}</span>
        <input type="text" autocapitalize="none" autocomplete="off" spellcheck="false" placeholder="/downloads" bind:value={dir} oninput={() => (msg = null)} />
      </label>
      <label class="mf-field"><span>{t('Kategorie in SABnzbd')}</span>
        <input type="text" autocapitalize="none" autocomplete="off" spellcheck="false" placeholder="music" bind:value={category} oninput={() => (msg = null)} />
      </label>
      <div class="mf-field">
        <span id="un-fmt">{t('Formate')}</span>
        <div class="mf-chips" role="group" aria-labelledby="un-fmt">
          {#each [['flac', 'FLAC'], ['mp3', t('MP3 (320 oder V0)')]] as [f, name] (f)}
            <button type="button" class="mf-chip" class:on={formats.includes(f)} aria-pressed={formats.includes(f)} onclick={() => flip(f)}>{name}</button>
          {/each}
        </div>
      </div>
      <label class="mf-field"><span>{t('So oft sucht Soulseek zuerst (1 bis 20)')}</span>
        <input type="number" min="1" max="20" step="1" inputmode="numeric" bind:value={tries} />
      </label>
      <p class="mf-msg" class:ad-err={msg?.bad} role="status">{msg?.text ?? ''}</p>
      <ErrorCode number={msg?.number} />
      <div class="mf-acts">
        <button class="ad-btn primary" type="submit" disabled={busy}>{t('Speichern')}</button>
        <button class="ad-btn" type="button" disabled={!canTest || testing} onclick={test}>{t('Verbindung testen')}</button>
        {#if saved}
          <button class="ad-btn" type="button" disabled={busy || !on} onclick={runNow}>{t('Jetzt suchen')}</button>
          {#if confirmDrop}
            <button class="ad-btn danger" type="button" disabled={busy} onclick={drop}>{t('Wirklich trennen')}</button>
          {:else}
            <button class="ad-btn danger" type="button" onclick={() => (confirmDrop = true)}>{t('Trennen')}</button>
          {/if}
        {/if}
      </div>
    </form>
    {/if}
    </div>
    {#each trouble as line (line)}
      {#if line !== msg?.text}<p class="ad-foot ad-err" role="alert">{line}</p>{/if}
    {:else}
      <p class="ad-foot">{t('Usenet holt Alben, die Soulseek nicht findet. Ohne Soulseek und Lidarr holt es alle.')}</p>
    {/each}
  </div>
{/if}

<style>
  .turn {
    display: grid;
    transition: transform var(--motion-press);
  }

  .turn.open {
    transform: rotate(180deg);
  }

  @media (prefers-reduced-motion: reduce) {
    .turn {
      transition: none;
    }
  }
</style>
