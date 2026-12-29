<script lang="ts">
  import { tick } from 'svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import { v1 } from '#lib/api/client';
  import { keepShown, loading, recall, remember, settle, type Load } from '#lib/state/load';
  import { canComment, canDelete, canSetStatus, ISSUE_MAX, cleanMessage, issueError, issueSub, issuesAny, sortIssues, tmdbOf, type Issue } from '#lib/issues';
  import { issueRights } from '#lib/state/issues.svelte';
  import { session } from '#lib/state/session.svelte';
  import { requestsFlag } from '#lib/state/requests.svelte';
  import { ago } from '#lib/livetv-rules';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { poster } from '#lib/ui/poster';
  import Chip from '#lib/parts/Chip.svelte';
  import Face from '#lib/parts/Face.svelte';
  import Field from '#lib/parts/Field.svelte';
  import Row from '#lib/parts/Row.svelte';
  import Sheet from '#lib/parts/Sheet.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';
  import { ask } from '#lib/parts/ask';
  import { toast } from '#lib/parts/toast';
  import { t } from '#lib/i18n';

  // `off`: the engine has no issue service (a Seerr answers), or this person has no issue right. Not an error.
  type View = Load<Issue[]> | { kind: 'off' };
  let view = $state<View>(loading);
  let notice = $state('');
  let busy = $state('');
  let open = $state('');
  let draft = $state('');
  let show = $state<'open' | 'resolved'>('open');

  const me = $derived(session.user?.id ?? '');
  const access = $derived(issueRights.access);

  async function fetchAll(): Promise<Issue[] | 'off'> {
    await requestsFlag.refresh();
    await issueRights.load();
    if (!requestsFlag.enabled || !issuesAny(issueRights.access)) return 'off';
    try {
      return sortIssues(await v1.issues());
    } catch (e) {
      if ((e as { code?: string }).code === 'not_found') return 'off';
      throw e;
    }
  }

  async function load() {
    // Opened again it is there at once and looks behind it for what is new.
    const was = recall<Issue[]>('issues') ?? loading;
    view = was;
    notice = '';
    const r = await settle(fetchAll, (d) => d !== 'off' && d.length === 0);
    const next: View = r.kind === 'ready' ? (r.data === 'off' ? { kind: 'off' } : { kind: 'ready', data: r.data }) : r;
    if (next.kind === 'off') return void (view = next);
    remember('issues', next);
    view = keepShown(was, next);
  }
  $effect(() => {
    void load();
  });

  function put(row: Issue) {
    if (view.kind !== 'ready') return;
    view = { kind: 'ready', data: sortIssues(view.data.map((x) => (x.id === row.id ? row : x))) };
  }

  async function run(i: Issue, f: () => Promise<void>) {
    if (busy) return;
    busy = i.id;
    notice = '';
    try {
      await f();
    } catch (e) {
      notice = issueError(e);
    } finally {
      busy = '';
    }
  }

  const flip = (i: Issue) =>
    run(i, async () => {
      const row = i.status === 'open' ? await v1.resolveIssue(i.id) : await v1.reopenIssue(i.id);
      open = '';
      put(row);
      await tick(); // the line stands on the page, not in the sheet that is leaving
      toast(row.status === 'open' ? t('Wieder offen') : t('Erledigt'));
    });
  const send = (i: Issue) =>
    run(i, async () => {
      const m = cleanMessage(draft);
      if (!m) return;
      put(await v1.commentIssue(i.id, m));
      draft = '';
    });
  async function remove(i: Issue) {
    if (busy) return;
    open = '';
    if (!(await ask(t('Problem löschen?'), t('Löschen')))) return;
    await run(i, async () => {
      await v1.deleteIssue(i.id);
      if (view.kind === 'ready') view = { kind: 'ready', data: view.data.filter((x) => x.id !== i.id) };
      toast(t('Problem gelöscht'));
    });
    if (notice) toast(notice, 'warn');
  }

  // A report names the film by its TMDB number: the title on this server is looked up when the sheet opens, and offered only if it is here.
  let here = $state('');
  async function find(i: Issue) {
    here = '';
    const found = await v1.search(i.title).then((r) => (i.kind === 'movie' ? r.movies : r.series), () => []);
    for (const x of found.filter((f) => f.title === i.title).slice(0, 5)) {
      const item = await v1.item(x.id).catch(() => null);
      if (open !== i.id) return;
      if (item && tmdbOf(item.providerIds) === i.tmdbId) return void (here = x.id);
    }
  }
  function look(i: Issue) {
    open = i.id;
    draft = '';
    notice = '';
    void find(i);
  }
  const shown = $derived(view.kind === 'ready' ? view.data.find((x) => x.id === open) : undefined);
  const list = $derived(view.kind === 'ready' ? view.data.filter((x) => x.status === show) : []);
  const upper = (x: string) => x.charAt(0).toUpperCase() + x.slice(1);
  const when = (ms: number) => upper(ago(ms, Date.now()));
  const last = (i: Issue) => i.comments.at(-1)?.message ?? '';
</script>

<svelte:head><title>{t('Probleme')} · Swiftly</title></svelte:head>

<div class="read pad-top s-page">
  <h1 class="name">{t('Probleme')}</h1>
  {#if view.kind === 'ready' || view.kind === 'empty'}
    <div class="chips" role="group" aria-label={t('Stand')}>
      <Chip on={show === 'open'} onclick={() => (show = 'open')}>{t('Offen')}</Chip>
      <Chip on={show === 'resolved'} onclick={() => (show = 'resolved')}>{t('Erledigt')}</Chip>
    </div>
    {#if list.length}
      <ul class="rows" aria-label={access.view ? t('Gemeldete Probleme') : t('Meine Probleme')}>
        {#each list as i (i.id)}
          <li>
            <button type="button" class="row s-c" aria-haspopup="dialog" onclick={() => look(i)}>
              <span class="ithumb s-c" use:poster={i.poster}></span>
              <span class="two"><b>{i.title}</b><small>{[issueSub(i), i.userName, when(i.updatedAt)].filter(Boolean).join(' · ')}</small><small class="last">{last(i)}</small></span>
              <Sign n="right" />
            </button>
          </li>
        {/each}
      </ul>
    {:else}<State n="check" title={show === 'open' ? t('Keine offenen Probleme') : t('Noch nichts erledigt')} />{/if}
  {:else if view.kind === 'off'}
    <State n="report" title={t('Probleme melden gibt es hier nicht')} text={t('Dafür fehlt dir das Recht, oder der Server nimmt keine Meldungen an.')} />
  {:else}
    <StateView state={view} retry={load}>
      {#snippet skeleton()}
        <div class="rows wait">{#each Array(4) as _, n (n)}<div class="row"><span class="s-sk ithumb s-c"></span><span class="two"><i class="s-sk l1"></i><i class="s-sk l2"></i></span></div>{/each}</div>
      {/snippet}
    </StateView>
  {/if}
</div>

{#if shown}
  {@const i = shown}
  {@const talk = canComment(i, me, access)}
  <Sheet title={i.title} close={() => (open = '')}>
    <p class="s-say">{issueSub(i)} · {when(i.updatedAt)}</p>
    <ul class="talk">
      {#each i.comments as c (c.id)}
        <li><Face name={c.userName || '?'} id={c.userId || undefined} picture={c.hasAvatar} size={32} /><span><b>{c.userName || t('Gelöschtes Konto')}</b>{c.message}</span></li>
      {/each}
    </ul>
    {#if talk}
      <form class="s-lab" onsubmit={(e) => (e.preventDefault(), void send(i))}><Field n="bubble" label={t('Antworten')} maxlength={ISSUE_MAX} autocomplete="off" bind:value={draft} /></form>
    {/if}
    {#if notice}<p class="s-err bad" role="alert">{notice}</p>{/if}
    {#if canSetStatus(i, me, access)}<Row n={i.status === 'open' ? 'tick' : 'reload'} title={i.status === 'open' ? t('Erledigt') : t('Wieder öffnen')} disabled={busy !== ''} onclick={() => flip(i)} />{/if}
    {#if here}<Row n="right" title={t('Titel öffnen')} onclick={() => goto(resolve('/item/[id]', { id: here }))} />{/if}
    {#if canDelete(i, me, access)}<Row n="trash" title={t('Löschen')} disabled={busy !== ''} onclick={() => remove(i)} />{/if}
    {#snippet end()}
      <button type="button" class="s-quiet" onclick={() => (open = '')}>{t('Schließen')}</button>
      {#if talk}<button type="button" disabled={busy !== '' || !cleanMessage(draft)} onclick={() => send(i)}>{t('Senden')}</button>{/if}
    {/snippet}
  </Sheet>
{/if}

<style>
  .read {
    max-width: var(--p-760);
    padding-bottom: var(--p-170);
  }

  .name {
    padding: 0 var(--page-x);
    font-size: var(--p-28);
    font-weight: 700;
    line-height: var(--p-32);
    letter-spacing: -0.4px;
  }

  .chips {
    display: flex;
    gap: var(--p-8);
    padding: var(--p-12) var(--page-x) var(--p-16);
  }

  .rows {
    max-width: var(--p-700);
    padding: 0 calc(var(--page-x) - var(--p-8));
    list-style: none;
  }

  .rows.wait {
    margin-top: var(--p-60);
  }

  .row {
    --r: var(--r-row);
    --s: var(--p-16);

    display: flex;
    align-items: center;
    gap: var(--p-12);
    width: 100%;
    min-height: var(--p-70);
    padding: var(--p-8);
    text-align: left;
    transition: background-color var(--time-quick);
  }

  .row > :global(.s-g) {
    flex: none;
    color: var(--color-text-tertiary);
  }

  .ithumb {
    --r: var(--r-s);

    flex: none;
    width: var(--p-36);
    height: var(--p-54);
    background-color: var(--color-surface-raised);
    background-position: center;
    background-size: cover;
  }

  .two {
    flex: 1;
  }

  .two > * {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .two b {
    font-weight: 600;
  }

  .two small {
    font-size: var(--p-13);
    line-height: var(--p-16);
    color: var(--color-text-tertiary);
  }

  .two .last {
    color: var(--color-text-secondary);
  }

  .l1,
  .l2 {
    width: 60%;
    height: var(--p-12);
  }

  .l2 {
    width: 40%;
    margin-top: var(--p-8);
  }

  .talk {
    display: grid;
    gap: var(--p-14);
    margin: 0;
    padding: var(--p-4) var(--p-20) var(--p-14);
    list-style: none;
  }

  .talk li {
    display: flex;
    gap: var(--p-10);
    font-size: var(--p-15);
    line-height: var(--p-20);
    color: var(--color-text-secondary);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .talk b {
    display: block;
    font-size: var(--p-13);
    font-weight: 600;
    line-height: var(--p-16);
    color: var(--color-text-primary);
  }

  .talk :global(.s-face) {
    background: var(--color-surface-pressed);
  }

  .bad {
    padding: 0 var(--p-20) var(--p-14);
  }

  @media (hover: hover) {
    button.row:hover {
      background: var(--color-overlay-hover);
    }
  }
</style>
