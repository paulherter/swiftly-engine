<script lang="ts">
  // Soulseek (slskd): the connection of the music downloader. The saved key never comes back, only masked.
  import { onMount } from 'svelte';
  import { admin, type SlskdProbe, type SlskdView } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { numberOf, type ErrorNumber } from '#lib/api/core';
  import ErrorCode from '#lib/parts/ErrorCode.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import Icon from '#lib/ui/Icon.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import Toggle from '#lib/ui/Toggle.svelte';
  import { t } from '#lib/i18n';

  let view = $state<Load<SlskdView | null>>(loading);
  let url = $state('');
  let key = $state('');
  let dir = $state('');
  let mode = $state<'fallback' | 'primary'>('fallback');
  let formats = $state<string[]>(['flac', 'mp3']);
  let speed = $state(0);
  let enabled = $state(true);
  let saved = $state(false);
  let busy = $state(false);
  let testing = $state(false);
  let msg = $state<{ bad: boolean; text: string; number?: ErrorNumber } | null>(null);
  let confirmDrop = $state(false);
  // The form opens on demand; the page shows one row with the state.
  let open = $state(false);

  function fill(v: SlskdView | null) {
    saved = v !== null;
    url = v?.url ?? '';
    key = '';
    dir = v?.downloadsDir ?? '';
    mode = v?.mode ?? 'fallback';
    formats = v?.formats?.length ? [...v.formats] : ['flac', 'mp3'];
    speed = v?.minSpeedKib ?? 0;
    enabled = v?.enabled ?? true;
  }
  async function load() {
    view = loading;
    view = await settle(() => admin.slskd());
    if (view.kind === 'ready') fill(view.data);
  }
  onMount(() => void load());

  const flip = (f: string) => (formats = formats.includes(f) ? formats.filter((x) => x !== f) : [...formats, f]);
  const canTest = $derived(url.trim().length > 0 && (key.trim().length > 0 || saved));
  const probeText = (p: SlskdProbe) => {
    const who = p.status.loggedIn ? t('Angemeldet als {name}', { name: p.status.username ?? '?' }) : p.status.connected ? t('Mit Soulseek verbunden, aber nicht angemeldet') : t('slskd läuft, ist aber nicht mit Soulseek verbunden');
    const folder = p.downloadsDirOk === true ? t('Den Ordner kann der Server lesen.') : p.downloadsDirOk === false ? t('Den Ordner kann der Server nicht lesen.') : '';
    return `${t('Verbunden · slskd {version}', { version: p.status.version })}. ${who}. ${folder}`.trim();
  };

  async function test() {
    if (testing || !canTest) return;
    testing = true;
    msg = { bad: false, text: t('Wir testen …') };
    try {
      const p = await admin.slskdTest({ url: url.trim(), ...(key.trim() ? { apiKey: key.trim() } : {}), ...(dir.trim() ? { downloadsDir: dir.trim() } : {}) });
      msg = { bad: !p.status.loggedIn || p.downloadsDirOk === false, text: probeText(p) };
    } catch (e) {
      msg = { bad: true, text: errorText(e), number: numberOf(e) };
    }
    testing = false;
  }

  async function save(ev: SubmitEvent) {
    ev.preventDefault();
    if (busy) return;
    if (!url.trim()) return void (msg = { bad: true, text: t('Trag die Adresse ein.') });
    if (!saved && !key.trim()) return void (msg = { bad: true, text: t('Trag den API-Schlüssel ein.') });
    if (!dir.trim()) return void (msg = { bad: true, text: t('Trag den Download-Ordner ein.') });
    if (formats.length === 0) return void (msg = { bad: true, text: t('Wähl mindestens ein Format.') });
    busy = true;
    try {
      const v = await admin.slskdSave({ url: url.trim(), ...(key.trim() ? { apiKey: key.trim() } : {}), downloadsDir: dir.trim(), mode, formats, minSpeedKib: Math.max(0, Math.floor(speed || 0)), enabled });
      view = { kind: 'ready', data: v };
      fill(v);
      msg = { bad: false, text: t('Gespeichert') };
    } catch (e) {
      msg = { bad: true, text: errorText(e), number: numberOf(e) };
    }
    busy = false;
  }

  async function drop() {
    if (busy) return;
    busy = true;
    try {
      await admin.slskdDelete();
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
      const r = await admin.slskdRun();
      msg = { bad: false, text: t('Fertig: {a} gesucht, {b} geholt, {c} übernommen', { a: r.searched, b: r.grabbed, c: r.imported }) };
    } catch (e) {
      msg = { bad: true, text: errorText(e), number: numberOf(e) };
    }
    busy = false;
  }
</script>

<h2 class="ad-sec">{t('Soulseek (slskd)')}</h2>
{#if view.kind !== 'ready'}
  <StateView state={view} retry={load}>
    {#snippet skeleton()}<div class="ad-group"><div class="ad-skel"></div><div class="ad-skel"></div></div>{/snippet}
  </StateView>
{:else}
  <div class="ad-in">
    <div class="ad-group">
    <button class="ad-row" type="button" aria-expanded={open} onclick={() => (open = !open)}>
      <span class="ic"><Icon lucide="download" role="row" /></span>
      <div class="tx"><b>{saved && !open ? t('Zugang ändern') : t('Zugang')}</b></div>
      <span class="ad-chip" class:good={saved && enabled} class:off={!saved || !enabled}>{saved ? (enabled ? t('Verbunden') : t('Aus')) : t('Noch nicht eingerichtet')}</span>
      <span class="turn" class:open><Icon lucide="chevron-down" role="inline" class="chev" /></span>
    </button>
    {#if open}
    <form class="mf" onsubmit={save}>
      {#if saved}<div class="mf-ev"><span>{t('Soulseek an')}</span><Toggle on={enabled} label={t('Soulseek an')} change={(on) => (enabled = on)} /></div>{/if}
      <label class="mf-field"><span>{t('Adresse')}</span>
        <input type="url" inputmode="url" autocapitalize="none" autocomplete="off" spellcheck="false" placeholder="http://slskd:5030" bind:value={url} oninput={() => (msg = null)} />
      </label>
      <label class="mf-field"><span>{t('API-Schlüssel')}</span>
        <input type="password" autocomplete="off" spellcheck="false" placeholder={saved ? t('Leer lassen, um den alten zu behalten') : t('API-Schlüssel')} bind:value={key} oninput={() => (msg = null)} />
      </label>
      <label class="mf-field"><span>{t('Download-Ordner von slskd')}</span>
        <input type="text" autocapitalize="none" autocomplete="off" spellcheck="false" placeholder="/downloads" bind:value={dir} oninput={() => (msg = null)} />
      </label>
      <label class="mf-field"><span>{t('Wann holt Soulseek Alben?')}</span>
        <select bind:value={mode}>
          <option value="fallback">{t('Nur wenn kein Lidarr verbunden ist')}</option>
          <option value="primary">{t('Immer')}</option>
        </select>
      </label>
      <div class="mf-field">
        <span id="sl-fmt">{t('Formate')}</span>
        <div class="mf-chips" role="group" aria-labelledby="sl-fmt">
          {#each [['flac', 'FLAC'], ['mp3', t('MP3 (320 oder V0)')]] as [f, name] (f)}
            <button type="button" class="mf-chip" class:on={formats.includes(f)} aria-pressed={formats.includes(f)} onclick={() => flip(f)}>{name}</button>
          {/each}
        </div>
      </div>
      <label class="mf-field"><span>{t('Langsamer als … KiB/s überspringen (0 = alle)')}</span>
        <input type="number" min="0" step="10" inputmode="numeric" bind:value={speed} />
      </label>
      <p class="mf-msg" class:ad-err={msg?.bad} role="status">{msg?.text ?? ''}</p>
      <ErrorCode number={msg?.number} />
      <div class="mf-acts">
        <button class="ad-btn primary" type="submit" disabled={busy}>{t('Speichern')}</button>
        <button class="ad-btn" type="button" disabled={!canTest || testing} onclick={test}>{t('Verbindung testen')}</button>
        {#if saved}
          <button class="ad-btn" type="button" disabled={busy || !enabled} onclick={runNow}>{t('Jetzt suchen')}</button>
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
