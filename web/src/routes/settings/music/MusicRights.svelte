<script lang="ts">
  // Music requests: the server-wide limit and the rights (and own limit) of every person. Same build as the Swiftly Wish rights.
  import { onMount } from 'svelte';
  import { admin, type Person } from '#lib/api/admin';
  import { settle, loading, type Load } from '#lib/state/load';
  import Icon from '#lib/ui/Icon.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import Sheet from '#lib/ui/Sheet.svelte';
  import Toggle from '#lib/ui/Toggle.svelte';
  import { t } from '#lib/i18n';
  import { limitText } from '#lib/requests';
  import { MUSIC_RIGHTS, musicBody, musicForm, musicHas, musicQuotaBody, musicWith } from '#lib/music-rights';
  import { failText } from '#lib/settings/wish';

  let view = $state<Load<{ quota: { albums: number | null; days: number }; users: Person[] }>>(loading);
  async function load() {
    view = loading;
    view = await settle(async () => {
      const [quota, users] = await Promise.all([admin.musicQuota(), admin.users()]);
      return { quota, users };
    });
  }
  onMount(() => void load());

  let qAlbums = $state('');
  let qDays = $state('');
  let qMsg = $state<{ bad: boolean; text: string } | null>(null);
  let qBusy = $state(false);
  $effect(() => {
    if (view.kind === 'ready') {
      qAlbums = limitText(view.data.quota.albums);
      qDays = String(view.data.quota.days);
    }
  });
  const problemText = (p: 'numbers' | 'days') => (p === 'days' ? t('Die Tage müssen zwischen 1 und 3650 liegen.') : t('Nimm ganze Zahlen, oder lass das Feld leer für kein Limit.'));
  async function saveQuota(ev: SubmitEvent) {
    ev.preventDefault();
    if (qBusy || view.kind !== 'ready') return;
    const next = musicQuotaBody(qAlbums, qDays);
    if ('problem' in next) return void (qMsg = { bad: true, text: problemText(next.problem) });
    qBusy = true;
    qMsg = null;
    try {
      await admin.musicSetQuota(next);
      view = { kind: 'ready', data: { ...view.data, quota: next } };
      qMsg = { bad: false, text: t('Gespeichert') };
    } catch (e) {
      qMsg = { bad: true, text: failText(e) };
    }
    qBusy = false;
  }

  type Edit = { kind: 'load'; user: Person } | { kind: 'error'; user: Person; message: string } | { kind: 'form'; user: Person };
  let edit = $state<Edit | null>(null);
  let perm = $state(0);
  let inherit = $state(true);
  let uAlbums = $state('');
  let uDays = $state('');
  let problem = $state('');
  let busy = $state(false);

  async function open(user: Person) {
    edit = { kind: 'load', user };
    problem = '';
    busy = false;
    try {
      const f = musicForm(await admin.musicRights(user.id));
      perm = f.perm;
      inherit = f.inherit;
      uAlbums = f.albums;
      uDays = f.days;
      edit = { kind: 'form', user };
    } catch (e) {
      edit = { kind: 'error', user, message: failText(e) };
    }
  }
  async function save(ev: SubmitEvent) {
    ev.preventDefault();
    if (busy || edit?.kind !== 'form') return;
    const user = edit.user;
    const rights = musicBody({ perm, inherit, albums: uAlbums, days: uDays });
    if ('problem' in rights) return void (problem = problemText(rights.problem));
    busy = true;
    problem = '';
    try {
      await admin.musicSetRights(user.id, rights);
      edit = null;
    } catch (e) {
      busy = false;
      problem = failText(e);
    }
  }
  const close = () => (edit = null);
</script>

<h2 class="ad-sec">{t('Musik-Anfragen')}</h2>
{#if view.kind !== 'ready'}
  <StateView state={view} retry={load}>
    {#snippet skeleton()}
      <div class="ad-group pg-sk"><div></div></div>
    {/snippet}
  </StateView>
{:else}
  <div class="ad-in">
    <div class="ad-group">
      <form class="ad-row col noicon pg-rowform" onsubmit={saveQuota}>
        <div class="tx"><b>{t('Limit für alle')}</b></div>
        <div class="pg-grid">
          <label><span>{t('Alben')}</span><input class="ad-field" inputmode="numeric" placeholder={t('kein Limit')} bind:value={qAlbums} /></label>
          <label><span>{t('Zeitraum in Tagen')}</span><input class="ad-field" inputmode="numeric" bind:value={qDays} /></label>
        </div>
        <div class="pg-acts">
          <span class="pg-msg" class:ad-err={qMsg?.bad} role="status">{qMsg?.text ?? ''}</span>
          <button class="ad-btn primary" type="submit" disabled={qBusy}>{t('Speichern')}</button>
        </div>
      </form>
    </div>
    <p class="ad-foot">{t('Admins und Verwalter haben kein Limit.')}</p>

    <h2 class="ad-sec">{t('Rechte pro Person')}</h2>
    <div class="ad-group">
      {#each view.data.users as u (u.id)}
        <button class="ad-row" onclick={() => open(u)} aria-label={t('Rechte von {name} bearbeiten', { name: u.name })}>
          <span class="ad-av">{u.name.slice(0, 1).toUpperCase()}</span>
          <div class="tx"><b class="ad-wrap">{u.name}</b></div>
          {#if u.isAdmin}<span class="ad-chip">{t('Darf alles')}</span>{/if}
          <Icon name="caret-right" role="inline" class="chev" />
        </button>
      {:else}
        <div class="pg-none">{t('Noch keine Person')}</div>
      {/each}
    </div>
  </div>
{/if}

{#if edit}
  {@const e = edit}
  <Sheet title={t('Rechte von {name}', { name: e.user.name })} {close}>
    {#if e.kind === 'load'}
      <p class="snote" aria-busy="true">{t('Wir laden …')}</p>
    {:else if e.kind === 'error'}
      <div class="pg-form">
        <p class="serr" role="alert">{e.message}</p>
        <button class="wbtn" onclick={() => open(e.user)}>{t('Nochmal versuchen')}</button>
      </div>
    {:else}
      <form id="music-rights" class="pg-form" onsubmit={save}>
        {#if e.user.isAdmin}<p class="snote">{t('Admins dürfen immer alles.')}</p>{/if}
        {#each MUSIC_RIGHTS as r (r.id)}
          <div class="pg-switch"><span>{t(r.label)}</span><Toggle on={musicHas(perm, r.bit)} label={t(r.label)} change={(on) => (perm = musicWith(perm, r.bit, on))} /></div>
        {/each}
        <div class="pg-switch"><span>{t('Limit wie bei allen')}</span><Toggle on={inherit} label={t('Limit wie bei allen')} change={(on) => (inherit = on)} /></div>
        {#if !inherit}
          <div class="pg-grid">
            <div class="sfield"><label for="mr-a">{t('Alben')}</label><input id="mr-a" inputmode="numeric" placeholder={t('kein Limit')} bind:value={uAlbums} /></div>
            <div class="sfield"><label for="mr-d">{t('Zeitraum in Tagen')}</label><input id="mr-d" inputmode="numeric" bind:value={uDays} /></div>
          </div>
        {/if}
        {#if problem}<p class="serr" role="alert">{problem}</p>{/if}
      </form>
    {/if}
    {#snippet end()}
      <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
      {#if e.kind === 'form'}<button type="submit" form="music-rights" aria-busy={busy} disabled={busy}>{t('Speichern')}</button>{/if}
    {/snippet}
  </Sheet>
{/if}
