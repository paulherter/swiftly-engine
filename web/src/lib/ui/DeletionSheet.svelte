<script lang="ts">
  import { untrack } from 'svelte';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { v1 } from '../api/client';
  import { ApiError } from '../api/core';
  import type { Deletion, DeletionFiles } from '../api/types';
  import { deletionError, deletionWord, isMusic, isOver, musicWhat } from '../deletions';
  import { size } from '../format';
  import { t } from '../i18n';
  import Row from '../parts/Row.svelte';
  import Sheet from '../parts/Sheet.svelte';
  import { seasonsText } from '../request-cards';
  import { session } from '../state/session.svelte';
  import DeclineSheet from './DeclineSheet.svelte';

  // A wish for a title to be deleted: who asked and why, and what the one who looks at it may do. The files are ticked in the window of deleting.
  // `link`: the way to the title; not on its own page.
  let { deletion, manage = false, link = true, remove, again, changed, close }: { deletion: Deletion; manage?: boolean; link?: boolean; /** an administrator says yes */ remove?: () => void; /** ask once more after a no */ again?: () => void; changed: (d: Deletion | null) => void; close: () => void } = $props();
  const d = $derived(deletion);
  const open = $derived(d.state === 'open');
  const music = $derived(isMusic(d));
  const admin = $derived((!!remove || (music && manage)) && session.user?.isAdmin === true);
  /** Of music: which files go and which stay. */
  let files = $state.raw<DeletionFiles | null>(null);
  const goes = $derived(files?.files.filter((f) => f.goes) ?? []);
  const stays = $derived(files?.files.filter((f) => !f.goes) ?? []);
  const busy = $derived(stays.some((f) => f.why === 'in_use'));
  const unread = $derived(stays.some((f) => f.why === 'unreadable'));
  const bytes = $derived(goes.reduce((n, f) => n + f.bytes, 0));
  /** Radarr, Sonarr or Lidarr has it; null until the server said so. */
  let offered = $state<boolean | null>(null);
  let declining = $state(false);
  let sending = $state(false);
  let problem = $state('');
  // Who opens it by its address is known only a moment later.
  let asked = false;
  $effect(() => {
    if (!admin || !open || asked) return;
    asked = true;
    untrack(() => (music ? void lookAtFiles() : void v1.deleteOffer(d.itemId).then((yes) => (offered = yes), () => (offered = false))));
  });
  const people = $derived(d.people?.length ? d.people.map((p) => ({ id: p.userId, name: p.userName, seasons: p.seasons, reason: p.reason })) : d.own ? [{ id: '', name: '', seasons: d.seasons, reason: d.reason }] : []);

  async function lookAtFiles() {
    offered = null;
    try {
      files = await v1.deletionFiles(d.id);
      offered = goes.length > 0;
    } catch (e) {
      problem = deletionError(e);
    }
  }
  async function wipe() {
    if (sending || !files) return;
    sending = true;
    problem = '';
    try {
      const r = await v1.approveMusicDeletion(d.id, files.fingerprint);
      if (r.done) return (close(), changed(r.request));
      // Something is left of it: the list says what.
      await lookAtFiles();
    } catch (e) {
      if (e instanceof ApiError && e.code === 'delete_changed') await lookAtFiles();
      problem = deletionError(e);
    }
    sending = false;
  }
  async function send(run: () => Promise<Deletion>) {
    if (sending) return;
    sending = true;
    problem = '';
    try {
      const now = await run();
      close();
      changed(now);
    } catch (e) {
      problem = deletionError(e);
      sending = false;
      if (isOver(e)) changed(null);
    }
  }
  async function decline(reason?: string) {
    const now = await v1.declineDeletion(d.id, reason);
    close();
    changed(now);
  }
  // `close` takes the wish away: what is needed of it is read before.
  function toTitle() {
    const to = d.kind === 'artist' ? resolve('/music/artist/[id]', { id: d.itemId }) : d.kind === 'album' ? resolve('/music/album/[id]', { id: d.itemId }) : resolve('/item/[id]', { id: d.itemId });
    close();
    void goto(to);
  }
  function toAsk() {
    const ask = again;
    close();
    ask?.();
  }
  const done = () => void send(() => v1.deletionDone(d.id));
</script>

{#snippet list(head: string, n: number, l: DeletionFiles['files'])}
  <p class="count">{head} · {n}</p>
  <ul class="files">{#each l as f (f.path)}<li><small>{f.path}</small>{#if f.with?.length}<small>{t('Dazu: {files}', { files: f.with.join(', ') })}</small>{/if}{#if f.why === 'in_use'}<small>{t('Wird gerade geladen oder gehört.')}</small>{:else if f.why === 'unreadable'}<small>{t('Der Ordner ist gerade nicht lesbar.')}</small>{/if}</li>{/each}</ul>
{/snippet}

{#if declining}
  <DeclineSheet {decline} close={() => (declining = false)} />
{:else}
  <Sheet title={t('„{title}“ löschen', { title: d.title })} {close}>
    {#if music}<p class="s-say">{musicWhat(d)}</p>{/if}
    {#if !open}<p class="s-say" role="status">{deletionWord(d).text}{#if d.answer}<br />{t('Grund:')} {d.answer}{/if}</p>{/if}
    {#if people.length}
      <ul>
        {#each people as p (p.id)}
          {@const what = [p.name, d.kind === 'tv' ? seasonsText(p.seasons) || t('Ganze Serie') : ''].filter(Boolean).join(' · ')}
          {#if what || p.reason}<li>{#if what}<b>{what}</b>{/if}{#if p.reason}<small>{p.reason}</small>{/if}</li>{/if}
        {/each}
      </ul>
    {/if}
    {#if link && d.state !== 'deleted' && d.kind !== 'track'}<Row n={music ? 'music' : d.kind === 'tv' ? 'tv' : 'film'} title={t('Zum Titel')} onclick={toTitle} />{/if}
    {#if open && admin && offered}<Row n="check" title={t('Als erledigt markieren')} disabled={sending} onclick={done} />{/if}
    {#if goes.length}{@render list(t('Wird gelöscht'), goes.length, goes)}{/if}
    {#if goes.length && stays.length}{@render list(t('Bleibt'), stays.length, stays)}{/if}
    {#if files?.more}<p class="s-say" role="status">{t('Ein Teil davon ist für dich gesperrt und bleibt.')}</p>{/if}
    {#if open && admin && offered === false && music && (busy || unread || !stays.length)}{#if busy || unread}<p class="s-say" role="status">{busy ? t('Diese Musik wird gerade geladen oder gehört. Versuch es später noch mal.') : t('Der Ordner ist gerade nicht lesbar.')}</p>{/if}
    {:else if open && admin && offered === false && music}<p class="s-say" role="status">{t('Lidarr hat diese Musik nicht. Lösch sie von Hand.')}</p>
    {:else if open && admin && offered === false}<p class="s-say" role="status">{t('Radarr und Sonarr haben diesen Titel nicht. Lösch ihn von Hand.')}</p>{/if}
    {#if problem}<p class="s-say s-err" role="alert">{problem}</p>{/if}
    {#snippet end()}
      {#if open && manage && !(d.own && !admin)}
        <button type="button" class="s-quiet" disabled={sending} onclick={() => (declining = true)}>{t('Ablehnen')}</button>
        {#if admin && offered === false}
          <button type="button" aria-busy={sending} disabled={sending} onclick={done}>{t('Als erledigt markieren')}</button>
        {:else if admin}
          <button type="button" class="s-warn" aria-busy={sending || (offered === null && !problem)} disabled={sending || offered === null} onclick={() => (music ? void wipe() : (remove?.(), close()))}>{music && goes.length ? t('Löschen · {size}', { size: size(bytes) }) : t('Löschen')}</button>
        {:else}
          <button type="button" class="s-quiet" onclick={close}>{t('Schließen')}</button>
        {/if}
      {:else}
        <button type="button" class="s-quiet" onclick={close}>{t('Schließen')}</button>
        {#if open && d.own}<button type="button" aria-busy={sending} disabled={sending} onclick={() => void send(() => v1.withdrawDeletion(d.id))}>{t('Zurückziehen')}</button>{/if}
        {#if d.state === 'declined' && again}<button type="button" onclick={toAsk}>{t('Löschen anfragen')}</button>{/if}
      {/if}
    {/snippet}
  </Sheet>
{/if}

<style>
  ul {
    margin: 0;
    padding: var(--p-4) var(--p-20) var(--p-12);
    list-style: none;
  }

  .count {
    margin: 0;
    padding: var(--p-8) var(--p-20) 0;
    font-size: var(--p-13);
    line-height: var(--p-17);
    color: var(--color-text-secondary);
  }

  .files li {
    padding: var(--p-2) 0;
  }

  li {
    padding: var(--p-6) 0;
  }

  li b,
  li small {
    display: block;
    overflow-wrap: anywhere;
  }

  li b {
    font-weight: 500;
  }

  li small {
    margin-top: var(--p-2);
    font-size: var(--p-13);
    line-height: var(--p-17);
    color: var(--color-text-tertiary);
  }
</style>
