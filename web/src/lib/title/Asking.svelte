<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { v1 } from '../api/client';
  import { numberOf } from '../api/core';
  import { ALREADY_REQUESTED, errorText } from '../api/error-text';
  import { requestsApi } from '../api/requests';
  import type { DiscoverDetail, RequestRights, RequestRow, RequestStateName } from '../api/types';
  import { t } from '../i18n';
  import { ask } from '../parts/ask';
  import Btn from '../parts/Btn.svelte';
  import { openMenu } from '../parts/menu';
  import type { MenuRow } from '../parts/Menu.svelte';
  import Sign from '../parts/Sign.svelte';
  import { toast } from '../parts/toast';
  import { allThere, askError, askNow, canWithdraw, foundNothing, isOpen, keepNote, keptText, requestWords, saysItself, seasonPicks, seasonState, stateLabel, withdrawNote } from '../requests';
  import { features } from '../state/features.svelte';
  import { session } from '../state/session.svelte';
  import AskedBy from './AskedBy.svelte';
  import ApproveSheet from '../ui/ApproveSheet.svelte';
  import DeclineSheet from '../ui/DeclineSheet.svelte';
  import DeleteRequestSheet from '../ui/DeleteRequestSheet.svelte';
  import EditRequestSheet from '../ui/EditRequestSheet.svelte';
  import RequestSheet from '../ui/RequestSheet.svelte';

  // What this person may do about a title that is not here, or about one `season` of a series that is: ask, or, once somebody
  // asked, what the request waits for and the ways to decide on it. Nothing is ever asked for without a press on a button here.
  type Props = {
    d: DiscoverDetail; rights: RequestRights; request: RequestRow | null;
    /** its page here, once a part of it is on the server */ itemId?: string;
    season?: number;
    /** the season that is open on the page: ticked at first in the sheet */ from?: number;
    put: (x: { d?: DiscoverDetail; request?: RequestRow | null }, was: RequestRow | null) => void;
    reload: () => Promise<void>;
  };
  let { d, rights, request: r, itemId = '', season, from, put, reload }: Props = $props();
  let sheet = $state<'' | 'ask' | 'edit' | 'with' | 'decline' | 'delete'>('');
  let busy = $state(false);
  let gone = false;
  onDestroy(() => (gone = true));

  const c = $derived(d.card);
  const tv = $derived(c.kind === 'tv');
  const isAdmin = $derived(session.user?.isAdmin === true);
  $effect(() => {
    if (isAdmin) void features.refresh();
  });
  const manage = $derived(rights.manage);
  const mine = $derived(!!r && r.userId === session.user?.id);
  const one = $derived(season !== undefined);
  const stage = $derived(season === undefined ? (r?.state ?? d.request?.state ?? null) : seasonState(d, r, season));
  const open = $derived(tv && seasonPicks(d).some((s) => (season === undefined ? s.number > 0 : s.number === season) && isOpen(s)));
  const dead = $derived(stage === 'declined' || stage === 'failed');
  const kept = $derived(d.onWatchlist ?? c.onWatchlist ?? false);
  const extra = $derived(!!r && !!stage && (manage || (mine && r.state === 'pending')));
  const waits = $derived(stage ? stateLabel({ state: stage, progress: r?.progress, error: r?.error }).text : '');

  /** The seasons say where they stand: after a request the server is asked again, behind the page. `was`: the request it was done to,
   *  as it was when the deed began; until the answer another season, with another request, can be open. */
  async function took(request: RequestRow | null, word: string, was = r) {
    const { kind, tmdbId } = c;
    put({ request }, was);
    // A line said while the sheet is still open would leave with it.
    await tick();
    toast(word);
    const now = await v1.discoverDetail(kind, tmdbId).catch(() => null);
    if (now && !gone) put({ d: now }, was);
  }
  async function doing(run: () => Promise<RequestRow | null>, word: string, was = r) {
    if (busy) return;
    busy = true;
    try {
      await took(await run(), word, was);
    } catch (e) {
      toast(errorText(e), 'warn');
    } finally {
      busy = false;
    }
  }
  function wish() {
    if (busy) return;
    // A film with nothing to choose or to know is asked for right away.
    if (tv || d.waitsForService || rights.request4k || manage) return void (sheet = 'ask');
    busy = true;
    const was = r;
    v1.request(c.kind, c.tmdbId)
      .then((x) => took(x, t('Angefragt'), was), (e) => {
        toast(askError(e), 'warn');
        // Somebody else was faster: the page shows how their request stands.
        if (numberOf(e)?.id === ALREADY_REQUESTED) return reload();
      })
      .finally(() => (busy = false));
  }
  /** Nothing runs any more of one that was declined: it only goes from the list. */
  const backWord = (x: RequestRow) => (x.state === 'declined' ? t('Entfernen') : t('Zurückziehen'));
  async function withdraw(x: RequestRow) {
    const no = x.state === 'declined';
    if (await ask(no ? t('Anfrage entfernen?') : t('Anfrage zurückziehen?'), backWord(x), { text: no ? undefined : withdrawNote(x) })) await doing(() => v1.withdraw(x.id).then(() => null), no ? t('Anfrage entfernt') : t('Anfrage zurückgezogen'), x);
  }
  const fetched: RequestStateName[] = ['processing', 'partially_available', 'available'];
  /** With the files: only an admin, only with the hidden feature on, only where there can be files. */
  const filesToo = (x: RequestRow) => isAdmin && features.on('wish-cleanup') && fetched.includes(x.state);
  async function remove(x: RequestRow) {
    if (filesToo(x)) return void (sheet = 'delete');
    if (await ask(t('Anfrage löschen?'), t('Löschen'), { text: fetched.includes(x.state) ? t('Dateien bleiben liegen') : undefined })) await doing(() => v1.withdraw(x.id).then(() => null), t('Anfrage gelöscht'), x);
  }
  async function keep(on: boolean) {
    if (busy) return;
    busy = true;
    const [was, of] = [r, d];
    try {
      const x = on ? await requestsApi.watchAdd(c.kind, c.tmdbId) : (await requestsApi.watchRemove(c.kind, c.tmdbId), null);
      if (gone) return;
      put({ d: { ...of, onWatchlist: on }, ...(x?.auto.request ? { request: x.auto.request } : {}) }, was);
      // Plain saved needs no word: the button shows it.
      if (x && keepNote(x.auto.result) !== 'saved') toast(keptText(keepNote(x.auto.result)));
    } catch (e) {
      toast(askError(e), 'warn');
    } finally {
      busy = false;
    }
  }
  function more(b: HTMLElement, x: RequestRow) {
    const back = mine && canWithdraw(x) && !filesToo(x);
    const rows: (MenuRow | false)[] = [
      x.state === 'pending' && { n: 'pencil', label: t('Bearbeiten'), pick: () => (sheet = 'edit') },
      manage && back && { n: x.state === 'declined' ? 'trash' : 'ccw', label: backWord(x), pick: () => void withdraw(x) },
      manage && !back && { n: 'trash', label: t('Löschen …'), warn: true, pick: () => void remove(x) }
    ];
    openMenu(b, { title: x.title, rows: rows.filter((y): y is MenuRow => !!y) });
  }
</script>

{#snippet column(n: 'plus' | 'sliders' | 'close' | 'ccw' | 'trash' | 'play' | 'bookmarkO' | 'bookmarkF', word: string, run: () => void, on?: boolean)}
  <button type="button" class="s-col-btn s-press" aria-pressed={on} disabled={busy} onclick={run}><Sign {n} /><span>{word}</span></button>
{/snippet}

{#if stage === 'pending' && r && manage}
  <Btn full n="tick" {busy} onclick={() => void doing(() => v1.approve(r.id), t('Freigegeben'))}>{t('Freigeben')}</Btn>
{:else if stage === 'failed' && r && manage}
  <Btn full n="reload" {busy} onclick={() => void doing(() => v1.retryRequest(r.id), t('Sucht nochmal'))}>{t('Nochmal versuchen')}</Btn>
{:else if stage && foundNothing(r) && r && manage}
  <Btn full n="reload" {busy} onclick={() => void doing(() => v1.retryRequest(r.id), t('Sucht nochmal'))}>{t('Erneut suchen')}</Btn>
{:else if dead && !(one ? !open : allThere(d))}
  <Btn full n="plus" {busy} onclick={wish}>{t('Nochmal anfragen')}</Btn>
{:else if !one && open && (stage === 'partially_available' || stage === 'available' || (!stage && d.inLibrary))}
  <Btn full n="plus" {busy} onclick={wish}>{t('Weitere Staffeln')}</Btn>
{:else if saysItself(stage, r, manage)}
  <div class="s-side-btn s-wait s-c">{waits}{#if r?.progress}<i class="s-done"><i style="transform: scaleX({Math.min(100, r.progress) / 100})"></i></i>{/if}</div>
{:else if one ? open : !stage && (!d.inLibrary || d.only4k)}
  <Btn full n="plus" {busy} onclick={wish}>{askNow()}</Btn>
{/if}
<div class="s-cols">
  {#if itemId && !one}{@render column('play', t('Ansehen'), () => void goto(resolve('/item/[id]', { id: itemId })))}{/if}
  {#if stage === 'pending' && r && manage}
    {@render column('sliders', t('Freigeben mit …'), () => (sheet = 'with'))}
    {@render column('close', t('Ablehnen'), () => (sheet = 'decline'))}
  {:else if r && stage && mine && canWithdraw(r) && !manage}
    {@render column(r.state === 'declined' ? 'trash' : 'ccw', backWord(r), () => void withdraw(r))}
  {:else if !one && !stage && !d.inLibrary}
    {@render column(kept ? 'bookmarkF' : 'bookmarkO', kept ? t('Gemerkt') : t('Merken'), () => void keep(!kept), kept)}
  {/if}
  {#if !one && open && (stage === 'approved' || stage === 'processing')}{@render column('plus', t('Weitere Staffeln'), wish)}{/if}
  {#if extra && r}<button type="button" class="s-col-btn s-press" aria-haspopup="menu" onclick={(e) => more(e.currentTarget, r)}><Sign n="dots" /><span>{t('Mehr')}</span></button>{/if}
</div>
{#if one && r && stage && requestWords(r, session.user).length}<p class="by"><AskedBy request={r} /></p>{/if}

{#if sheet === 'ask'}<RequestSheet card={c} detail={d} first={season !== undefined ? [season] : from !== undefined ? [from] : []} done={(x) => void took(x, t('Angefragt'))} late={() => void reload()} close={() => (sheet = '')} />{/if}
{#if r}
  {#if sheet === 'edit'}<EditRequestSheet request={r} detail={d} done={(x) => void took(x, t('Gesichert'))} close={() => (sheet = '')} />{/if}
  {#if sheet === 'with'}<ApproveSheet request={r} detail={d} done={(x) => void took(x, t('Freigegeben'))} close={() => (sheet = '')} />{/if}
  {#if sheet === 'decline'}<DeclineSheet request={r} done={(x, blocked) => void took(x, blocked ? t('Abgelehnt und gesperrt') : t('Abgelehnt'))} close={() => (sheet = '')} />{/if}
  {#if sheet === 'delete'}<DeleteRequestSheet request={r} done={(all, word) => (all ? void took(null, word) : void reload().then(() => toast(word)))} close={() => (sheet = '')} />{/if}
{/if}

<style>
  .by {
    margin: 0;
    font-size: var(--p-12);
    line-height: var(--p-15);
    color: var(--color-text-secondary);
  }

  .by :global(b) {
    font-weight: 400;
    color: var(--color-text-primary);
  }
</style>
