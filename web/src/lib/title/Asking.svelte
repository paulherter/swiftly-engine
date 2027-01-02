<script lang="ts">
  import { onDestroy, tick } from 'svelte';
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
  import type { Known } from './outside';
  import Sign from '../parts/Sign.svelte';
  import { toast } from '../parts/toast';
  import { aheadOf, askError, askNow, canWithdraw, foundNothing, isAhead, isOpen, keepNote, keptText, leftWord, mayAsk, outWord, removeNote, requestWords, saysItself, searchedWord, seasonPicks, seasonStanding, seasonState, stateLabel, wholeOnly, withdrawNote } from '../requests';
  import { features } from '../state/features.svelte';
  import { session } from '../state/session.svelte';
  import AskedBy from './AskedBy.svelte';
  import ApproveSheet from '../ui/ApproveSheet.svelte';
  import DeclineSheet from '../ui/DeclineSheet.svelte';
  import DeleteRequestSheet from '../ui/DeleteRequestSheet.svelte';
  import EditRequestSheet from '../ui/EditRequestSheet.svelte';
  import RequestSheet from '../ui/RequestSheet.svelte';

  // What this person may do about a film, or about one `season` of a series, that is not here: ask, or, once somebody asked, what the
  // request waits for and the ways to decide on it. It stands where "Abspielen" stands once the title is here (`head`), and for a season
  // of a series that is here above its episodes. Nothing is ever asked for without a press on a button here.
  type Props = {
    d: DiscoverDetail; rights: RequestRights | null; request: RequestRow | null;
    season?: number;
    /** the big button of the page, with what else belongs to the title */ head?: boolean;
    /** what is known without the catalogue only */ bare?: Known['bare'];
    /** more of the title for its menu */ rows?: MenuRow[];
    /** deletes what is here of it with its files; only given to who may */ wipe?: () => void;
    put: (x: { d?: DiscoverDetail; request?: RequestRow | null }, was: RequestRow | null) => void;
    reload: () => Promise<void>;
  };
  let { d, rights, request: r, season, head = false, bare, rows: beside = [], wipe, put, reload }: Props = $props();
  let sheet = $state<'' | 'ask' | 'edit' | 'with' | 'decline' | 'delete'>('');
  let busy = $state(false);
  let gone = false;
  let place: HTMLElement | undefined = $state();
  onDestroy(() => (gone = true));

  const c = $derived(d.card);
  const tv = $derived(c.kind === 'tv');
  const isAdmin = $derived(session.user?.isAdmin === true);
  $effect(() => {
    if (isAdmin) void features.refresh();
  });
  const manage = $derived(!!rights?.manage);
  const mine = $derived(!!r && r.userId === session.user?.id);
  const stage = $derived(season === undefined ? (r?.state ?? d.request?.state ?? null) : seasonState(d, r, season));
  const pick = $derived(season === undefined ? undefined : seasonPicks(d).find((s) => s.number === season));
  /** Here, but not for this person, or its page is not there yet. */
  const there = $derived(tv ? pick?.mark === 'have' : d.inLibrary && !d.only4k);
  const open = $derived(tv ? !!pick && isOpen(pick) : !there);
  /** A series without a season anybody knows of: there is nothing to ask for, and the page says so. */
  const unknown = $derived(head && tv && !pick && !seasonPicks(d).length);
  /** Why there is no button, in words. */
  const no = $derived(
    bare === 'off' || !mayAsk(rights, c.kind) ? (tv ? t('Du darfst keine Serien anfragen. Ein Administrator kann es dir erlauben.') : t('Du darfst keine Filme anfragen. Ein Administrator kann es dir erlauben.'))
    : d.waitsForService ? t('{name} ist nicht verbunden. Ohne geht Anfragen nicht.', { name: tv ? 'Sonarr' : 'Radarr' })
    : ''
  );
  const dead = $derived(stage === 'declined' || stage === 'failed');
  const kept = $derived(d.onWatchlist ?? c.onWatchlist ?? false);
  /** Something of it can still come: an administrator may say that is all. */
  const partly: RequestStateName[] = ['approved', 'processing', 'partially_available', 'failed'];
  const extra = $derived(!!r && ((!!stage && (manage || (mine && r.state === 'pending' && !(tv && wholeOnly(d))))) || (isAdmin && (!!r.completed || (tv && partly.includes(r.state))))));
  /** What is left of the person's limit; read again after they asked. */
  let after = $state.raw<RequestRights | null>(null);
  const left = $derived(leftWord(after ?? rights, c.kind));
  const searched = $derived(r && stage ? searchedWord(r) : '');
  /** One's own request goes with one press; for who manages requests it stands in the menu. */
  const back = $derived(!!r && !!stage && mine && canWithdraw(r) && !manage);
  /** Kept for later, as long as nobody asked for it. */
  const keeps = $derived(head && !bare && (kept || (!stage && !there)) && !no);
  const menu = $derived((extra && !!r) || beside.length > 0);
  const deeds = $derived((stage === 'pending' && !!r && manage) || keeps || back || menu);
  /** Not out yet: the day stands above or below, whoever asked for it or not. */
  const ahead = $derived(aheadOf(d, r, season));
  const standing = $derived(stage ? seasonStanding(stage, r, head || season === undefined, ahead) : null);
  const waits = $derived(standing ? (isAhead(standing) ? t('Angefragt') : stateLabel(standing).text) : '');

  async function again() {
    busy = true;
    await reload().finally(() => (busy = false));
  }
  /** The seasons say where they stand: after a request the server is asked again, behind the page. `was`: the request it was done to,
   *  as it was when the deed began; until the answer another season, with another request, can be open. */
  async function took(request: RequestRow | null, word: string, was = r) {
    const { kind, tmdbId } = c;
    put({ request }, was);
    if (left) void v1.rights().then((x) => (after = x), () => {});
    // A line said while the sheet is still open would leave with it.
    await tick();
    toast(word);
    // The button that was pressed is gone: who works with the keyboard goes on at the line in its place, not at the top of the page.
    if (!gone && document.activeElement === document.body) place?.focus({ preventScroll: true });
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
    if (tv || rights?.request4k || manage) return void (sheet = 'ask');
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
    if (!wipe && filesToo(x)) return void (sheet = 'delete');
    if (await ask(t('Anfrage löschen?'), t('Löschen'), { text: removeNote(x, x.userId === session.user?.id) })) await doing(() => v1.withdraw(x.id).then(() => null), t('Anfrage gelöscht'), x);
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
  function more(b: HTMLElement, x: RequestRow | null) {
    // Beside the way to delete the files the other one says that only the request goes.
    const back = !wipe && !!x && mine && canWithdraw(x) && !filesToo(x);
    const rows: (MenuRow | false | null | undefined)[] = [
      x?.state === 'pending' && { n: 'pencil', label: t('Bearbeiten'), pick: () => (sheet = 'edit') },
      x && isAdmin && tv && partly.includes(x.state) && { n: 'check', label: t('Als vollständig markieren'), pick: () => void doing(() => v1.completeRequest(x.id), t('Als vollständig markiert'), x) },
      x && isAdmin && x.completed && { n: 'ccw', label: t('Doch nicht vollständig'), pick: () => void doing(() => v1.notCompleteRequest(x.id), t('Nicht mehr als vollständig markiert'), x) },
      x && manage && back && { n: x.state === 'declined' ? 'trash' : 'ccw', label: backWord(x), pick: () => void withdraw(x) },
      x && manage && !back && { n: 'requests', label: t('Anfrage löschen'), warn: !wipe, pick: () => void remove(x) },
      ...beside,
      wipe && { n: 'trash', label: t('Löschen'), warn: true, pick: wipe }
    ];
    openMenu(b, { title: c.title, rows: rows.filter((y): y is MenuRow => !!y) });
  }
</script>

{#snippet says(word: string, part?: number | null)}
  <div class="s-side-btn s-wait s-c" tabindex="-1" bind:this={place}>{word}{#if part}<i class="s-done"><i style="transform: scaleX({Math.min(100, part) / 100})"></i></i>{/if}</div>
{/snippet}
{#snippet column(n: 'sliders' | 'close' | 'ccw' | 'trash' | 'bookmarkO' | 'bookmarkF', word: string, run: () => void, on?: boolean)}
  <button type="button" class="s-col-btn s-press" aria-pressed={on} disabled={busy} onclick={run}><Sign {n} /><span>{word}</span></button>
{/snippet}

{#if stage === 'pending' && r && manage}
  <Btn full n="tick" {busy} onclick={() => void doing(() => v1.approve(r.id), t('Freigegeben'))}>{t('Freigeben')}</Btn>
{:else if stage === 'failed' && r && manage}
  <Btn full n="reload" {busy} onclick={() => void doing(() => v1.retryRequest(r.id), t('Sucht nochmal'))}>{t('Nochmal versuchen')}</Btn>
{:else if stage && foundNothing(r) && r && manage}
  <Btn full n="reload" {busy} onclick={() => void doing(() => v1.retryRequest(r.id), t('Sucht nochmal'))}>{t('Erneut suchen')}</Btn>
{:else if saysItself(stage, r, manage)}
  {@render says(waits, standing?.shared ? null : r?.progress)}
{:else if head && (there || stage === 'available' || stage === 'partially_available')}
  {@render says(t('Auf deinem Server'))}
{:else if bare === 'loading'}
  <Btn full n="plus" disabled>{askNow()}</Btn>
{:else if bare === 'away'}
  <p class="no" role="status">{t('Mehr dazu lädt gerade nicht.')}</p>
  <Btn full kind="side" n="reload" {busy} onclick={() => void again()}>{t('Nochmal versuchen')}</Btn>
{:else if bare === 'none'}
  <p class="no" role="status">{t('Dazu gibt es hier nichts mehr.')}</p>
{:else if (open || unknown) && (!stage || dead)}
  {#if no}
    <p class="no" role="status">{no}</p>
    {#if d.waitsForService && isAdmin}<Btn full kind="side" n="gear" href={resolve('/settings/requests')}>{t('Verbinden')}</Btn>{/if}
  {:else if unknown}
    <p class="no" role="status">{t('Von dieser Serie sind noch keine Staffeln bekannt.')}</p>
  {:else}
    <Btn full n="plus" {busy} onclick={wish}>{dead ? t('Nochmal anfragen') : askNow()}</Btn>
    {#if left}<p class="by">{left}</p>{/if}
  {/if}
{:else if dead}
  <!-- What was declined is here all the same: there is nothing to ask for, only to read. -->
  {@render says(waits)}
{/if}
{#if deeds}
  <div class="s-cols">
    {#if stage === 'pending' && r && manage}
      {@render column('sliders', t('Freigeben mit …'), () => (sheet = 'with'))}
      {@render column('close', t('Ablehnen'), () => (sheet = 'decline'))}
    {:else if keeps}
      {@render column(kept ? 'bookmarkF' : 'bookmarkO', kept ? t('Gemerkt') : t('Merken'), () => void keep(!kept), kept)}
    {/if}
    {#if back && r}{@render column(r.state === 'declined' ? 'trash' : 'ccw', backWord(r), () => void withdraw(r))}{/if}
    {#if menu}<button type="button" class="s-col-btn s-press" aria-haspopup="menu" onclick={(e) => more(e.currentTarget, extra ? r : null)}><Sign n="dots" /><span>{t('Mehr')}</span></button>{/if}
  </div>
{/if}
{#if !head && ahead}<p class="by">{outWord(ahead)}</p>{/if}
{#if searched}<p class="by">{searched.charAt(0).toUpperCase() + searched.slice(1)}</p>{/if}
{#if !head && r && stage && requestWords(r, session.user).length}<p class="by"><AskedBy request={r} /></p>{/if}

{#if sheet === 'ask'}<RequestSheet card={c} detail={d} first={season === undefined ? [] : [season]} done={(x) => void took(x, t('Angefragt'))} late={() => void reload()} close={() => (sheet = '')} />{/if}
{#if r}
  {#if sheet === 'edit'}<EditRequestSheet request={r} detail={d} done={(x) => void took(x, t('Gesichert'))} close={() => (sheet = '')} />{/if}
  {#if sheet === 'with'}<ApproveSheet request={r} detail={d} done={(x) => void took(x, t('Freigegeben'))} close={() => (sheet = '')} />{/if}
  {#if sheet === 'decline'}<DeclineSheet request={r} done={(x, blocked) => void took(x, blocked ? t('Abgelehnt und gesperrt') : t('Abgelehnt'))} close={() => (sheet = '')} />{/if}
  {#if sheet === 'delete'}<DeleteRequestSheet request={r} done={(all, word) => (all ? void took(null, word) : void reload().then(() => toast(word)))} close={() => (sheet = '')} />{/if}
{/if}

<style>
  /* It stands in the place of the button, as high as one. */
  .no {
    display: grid;
    align-content: center;
    min-height: var(--p-52);
    margin: 0;
    line-height: var(--p-21);
    text-wrap: pretty;
    color: var(--color-text-secondary);
  }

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
