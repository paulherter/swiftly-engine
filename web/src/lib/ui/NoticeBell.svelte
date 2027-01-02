<script lang="ts">
  // The bell in the top bar: unread count and the list of "Mitteilungen" (GET /me/notices). A row opens what it is about
  // and marks itself read; "Alle gelesen" marks the rest. The cross takes one away, "Alle entfernen" all of them. Loading, empty and error each have their own look.
  import NoticePic from './NoticePic.svelte';
  import Btn from '../parts/Btn.svelte';
  import Pop from '../parts/Pop.svelte';
  import Round from '../parts/Round.svelte';
  import Sign from '../parts/Sign.svelte';
  import State from '../parts/State.svelte';
  import { toast } from '../parts/toast';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { onMount } from 'svelte';
  import { noticesApi, type Notice, type NoticeList } from '../api/notices';
  import { settle, loading, type Load } from '../state/load';
  import { noticeCount } from '../state/notices.svelte';
  import { features } from '../state/features.svelte';
  import { noticeAge, noticeHref, noticePage, noticeText, type NoticePage } from '../notices';
  import { outAlbum, outArtist } from '../outside-music';
  import { titleHref } from '../title/outside';
  import { t, lang } from '../i18n';

  let open = $state(false);
  let view = $state<Load<NoticeList>>(loading);
  let now = $state(Date.now());
  let btn: HTMLButtonElement | undefined = $state();

  onMount(() => {
    void noticeCount.refresh();
    const again = () => document.visibilityState === 'visible' && void noticeCount.refresh();
    const h = setInterval(again, 60_000);
    document.addEventListener('visibilitychange', again);
    return () => {
      clearInterval(h);
      document.removeEventListener('visibilitychange', again);
    };
  });

  async function load() {
    view = loading;
    view = await settle(() => noticesApi.list(30), (d) => d.notices.length === 0);
    if (view.kind === 'ready') noticeCount.set(view.data.unread);
    now = Date.now();
  }
  function toggle() {
    open = !open;
    if (open) void load();
  }
  function close(back = false) {
    open = false;
    if (back) btn?.focus();
  }

  /** Shows the change at once; when the server does not take it, the list as it was. */
  function change(before: NoticeList, notices: Notice[], ask: Promise<{ unread: number }>) {
    view = notices.length ? { kind: 'ready', data: { ...before, notices } } : { kind: 'empty' };
    ask.then(
      (r) => noticeCount.set(r.unread),
      () => {
        view = { kind: 'ready', data: before };
        toast(t('Das hat nicht geklappt'), 'warn');
      }
    );
  }
  function mark(list: NoticeList, ids: number[] | 'all') {
    const at = Date.now();
    const seen = list.notices.map((n) => (ids === 'all' || ids.includes(n.id) ? { ...n, readAt: n.readAt ?? at } : n));
    change(list, seen, ids === 'all' ? noticesApi.markAllRead() : noticesApi.markRead(ids));
  }
  function remove(list: NoticeList, id: number, e: MouseEvent) {
    // The keyboard goes on at the next row, else at the one before.
    const row = (e.currentTarget as HTMLElement).parentElement;
    const to = (row?.nextElementSibling ?? row?.previousElementSibling)?.querySelector<HTMLElement>('.x') ?? btn;
    change(list, list.notices.filter((n) => n.id !== id), noticesApi.remove([id]));
    to?.focus();
  }
  const removeAll = (list: NoticeList) => change(list, [], noticesApi.removeAll(Math.max(...list.notices.map((n) => n.id))));
  function wayTo(at: NoticePage, n: Notice): string {
    const text = (v: unknown) => (typeof v === 'string' ? v : '');
    switch (at.page) {
      case 'item': return resolve('/item/[id]', { id: at.id });
      case 'album': return resolve('/music/album/[id]', { id: at.id });
      case 'artist': return resolve('/music/artist/[id]', { id: at.id });
      case 'request': return titleHref({ kind: at.kind, tmdbId: Number(at.id) }, at.request);
      default: return (at.page === 'outAlbum' ? outAlbum : outArtist)({ mbid: at.mbid, name: text(n.args.title), artist: text(n.args.artist) });
    }
  }
  function pick(n: Notice) {
    if (view.kind === 'ready' && n.readAt === null) mark(view.data, [n.id]);
    const [at, to] = [noticePage(n, features.musicPages), noticeHref(n, features.musicPages)];
    close();
    if (at) return void goto(wayTo(at, n));
    if (n.deleteRequestId) return void goto(`${resolve('/requests')}?d=${n.deleteRequestId}`);
    if (to === '/music/artist/[id]' && n.itemId) void goto(resolve('/music/artist/[id]', { id: n.itemId }));
    else if (to === '/item/[id]' && n.itemId) void goto(resolve('/item/[id]', { id: n.itemId }));
    else if (to === '/issues' || to === '/requests' || to === '/music/requests' || to === '/settings/people') void goto(resolve(to));
  }
  const unreadNow = $derived(view.kind === 'ready' ? view.data.notices.filter((n) => n.readAt === null).length : 0);
</script>

{#snippet again()}<Btn kind="side" compact onclick={load}>{t('Nochmal versuchen')}</Btn>{/snippet}

<Round bind:el={btn} n="bell" dot={noticeCount.unread > 0} label={noticeCount.unread > 0 ? t('Mitteilungen, {n} ungelesen', { n: noticeCount.unread }) : t('Mitteilungen')} aria-haspopup="dialog" aria-expanded={open} onclick={toggle} />
{#if open && btn}
  <Pop anchor={btn} label={t('Mitteilungen')} {close} class="s-notes" dialog>
    <header><h3>{t('Mitteilungen')}</h3>{#if view.kind === 'ready' && unreadNow > 0}<button class="s-word" type="button" onclick={() => view.kind === 'ready' && mark(view.data, 'all')}>{t('Alle gelesen')}</button>{/if}</header>
    {#if view.kind === 'loading'}
      <div class="wait" aria-busy="true" aria-live="polite">{#each [0, 1, 2] as i (i)}<span class="s-sk s-c"></span>{/each}</div>
    {:else if view.kind === 'empty'}
      <State n="bell" title={t('Keine Mitteilungen')} />
    {:else if view.kind === 'offline'}
      <State n="nowifi" title={t('Server antwortet nicht')} ways={again} alert />
    {:else if view.kind === 'error'}
      <State n="warn" title={t('Das hat nicht geklappt')} text={view.message} ways={again} alert />
    {:else}
      {@const list = view.data}
      <div class="list">
        {#each list.notices as n (n.id)}
          {@const x = noticeText(n, t)}
          <div class="line">
            <button type="button" class="s-note" onclick={() => pick(n)}>
              <NoticePic {n} />
              <span class="s-tx"><b>{x.title}</b><small>{[x.sub, noticeAge(n.createdAt, now, t, lang)].filter(Boolean).join(' · ')}</small></span>
              {#if n.readAt === null}<i class="s-new"><span class="vh">{t('Ungelesen')}</span></i>{/if}
            </button>
            <button type="button" class="x" aria-label={t('{title} entfernen', { title: x.title })} title={t('Entfernen')} onclick={(e) => remove(list, n.id, e)}><Sign n="close" /></button>
          </div>
        {/each}
      </div>
      <button class="s-word all" type="button" onclick={() => removeAll(list)}>{t('Alle entfernen')}</button>
    {/if}
  </Pop>
{/if}

<style>
  .wait {
    display: grid;
    gap: var(--p-8);
    padding: var(--p-8) var(--p-16) var(--p-12);
  }

  .wait .s-sk {
    height: var(--p-54);
  }

  .s-tx {
    flex: 1;
  }

  .line {
    display: flex;
    align-items: center;
    border-top: 1px solid var(--color-line-hair);
  }

  .line .s-note,
  .line .x {
    border: 0;
  }

  .line .s-note {
    flex: 1;
    min-width: 0;
  }

  .line .x {
    --s: var(--p-16);

    display: grid;
    flex: none;
    place-items: center;
    width: var(--p-44);
    height: var(--p-44);
    padding: 0;
    color: var(--color-text-tertiary);
  }

  .s-word.all {
    justify-content: center;
    width: 100%;
    border-top: 1px solid var(--color-line-hair);
  }

  .line .x:hover {
    color: var(--color-text-primary);
  }

  .vh {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
