<script lang="ts">
  import Icon from '#lib/ui/Icon.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import { onMount, onDestroy } from 'svelte';
  import { ApiError, engineUrl, v1 } from '../../api/client';
  import { errorText } from '../../api/error-text';
  import type { MbSearch, MusicRequest } from '../../api/music';
  import { settle, loading, type Load } from '../../state/load';
  import { musicFlag } from '../../state/music.svelte';
  import { session } from '../../state/session.svelte';
  import { stateLabel } from '../../requests';
  import { releaseType, wishQueryOk } from '../../music-rules';
  import { t } from '../../i18n';
  import { serverEn } from '../../i18n/said';
  import Cover from './Cover.svelte';
  import '../wish.css';
  import Rail from '../Rail.svelte';
  import ReleaseTile from './ReleaseTile.svelte';
  import { loadReleases, cachedReleases } from '../../state/new-releases';
  import type { NewReleases, TopArtists } from '../../api/music';
  import ArtistTile from './ArtistTile.svelte';
  import { loadTopArtists, cachedTopArtists } from '../../state/top-artists';

  // "Musik anfragen" inside Anfragen: look an artist or album up at MusicBrainz, ask for it, follow its state. Swiftly Wish for music.
  let { flush = false }: { flush?: boolean } = $props();
  let mine = $state<Load<MusicRequest[]>>(loading);
  let q = $state('');
  let found = $state<{ kind: 'idle' } | { kind: 'busy' } | { kind: 'ready'; data: MbSearch } | { kind: 'failed'; text: string }>({ kind: 'idle' });
  let notice = $state('');
  let busy = $state('');
  // what was asked in this visit, by mbid, so a button turns into the state at once
  let asked = $state<Record<string, MusicRequest>>({});
  const rights = $derived(musicFlag.rights);
  // Who decides finds what waits first, as in the requests of films.
  const waiting = $derived(rights?.manage && mine.kind === 'ready' ? mine.data.filter((r) => r.state === 'pending') : []);
  const latest = $derived(mine.kind === 'ready' ? (rights?.manage ? mine.data.filter((r) => r.state !== 'pending') : mine.data) : []);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let ctl: AbortController | undefined;

  async function load() {
    mine = loading;
    // Who decides sees what everybody asked for.
    if (!musicFlag.rights) await musicFlag.refresh();
    mine = await settle(() => v1.musicRequests(!musicFlag.rights?.manage), (r) => r.length === 0 && false);
  }
  // "Neue Alben": the same MusicBrainz row as on the music start page, shown only to people who may ask. A throttled or failed answer leaves the row away.
  let rel = $state<NewReleases | null>(cachedReleases());
  // "Beliebte Künstler": sitewide charts. The engine answers empty when the row is off or the source is down; then the row stays away.
  let top = $state<TopArtists | null>(cachedTopArtists());
  // A throttled first answer (MusicBrainz 429 on a cold cache) is asked once more after its hint, so the row still comes.
  let relRetry: ReturnType<typeof setTimeout> | undefined;
  function releases(again: boolean) {
    void loadReleases().then((r) => {
      rel = r.kind === 'ready' ? r.data : null;
      const wait = r.kind === 'ready' ? r.data.retryAfterSecs : undefined;
      if (again && wait !== undefined && wait <= 30) relRetry = setTimeout(() => releases(false), Math.max(wait, 1) * 1000);
    });
  }
  onMount(() => {
    void load();
    void loadTopArtists().then((r) => (top = r.kind === 'ready' ? r.data : null));
    releases(true);
  });
  onDestroy(() => {
    clearTimeout(timer);
    clearTimeout(relRetry);
    ctl?.abort();
  });

  function typed() {
    clearTimeout(timer);
    ctl?.abort();
    if (!wishQueryOk(q)) {
      found = { kind: 'idle' };
      return;
    }
    found = { kind: 'busy' };
    timer = setTimeout(async () => {
      ctl = new AbortController();
      try {
        found = { kind: 'ready', data: await v1.musicBrainzSearch(q.trim(), ctl.signal) };
      } catch (e) {
        if (ctl.signal.aborted) return;
        // 429 and 502 both mean "try again later"; the engine itself down looks the same to the page.
        found = { kind: 'failed', text: e instanceof ApiError && e.kind === 'unauthorized' ? errorText(e) : t('Die Suche antwortet gerade nicht. Versuch es gleich noch mal.') };
      }
    }, 400);
  }

  const askText = (e: unknown) =>
    e instanceof ApiError && e.code === 'request_quota_exceeded'
      ? t('Dein Limit für Musik-Anfragen ist erreicht. Später geht es wieder.')
      : e instanceof ApiError && e.kind === 'server' && e.code === 'forbidden'
        ? t('Das darfst du nicht.')
        : errorText(e);

  async function ask(kind: 'artist' | 'album', mbid: string, title: string, artist?: string) {
    if (busy || asked[mbid]) return;
    busy = mbid;
    notice = '';
    try {
      const r = await v1.musicRequest(kind, mbid, title, artist);
      asked = { ...asked, [mbid]: r };
      if (mine.kind === 'ready') mine = { kind: 'ready', data: [r, ...mine.data.filter((x) => x.id !== r.id)] };
      else mine = { kind: 'ready', data: [r] };
    } catch (e) {
      notice = askText(e);
    } finally {
      busy = '';
    }
  }
  async function withdraw(r: MusicRequest) {
    if (busy) return;
    busy = r.id;
    notice = '';
    try {
      await v1.musicWithdraw(r.id);
      if (mine.kind === 'ready') mine = { kind: 'ready', data: mine.data.filter((x) => x.id !== r.id) };
      asked = Object.fromEntries(Object.entries(asked).filter(([, v]) => v.id !== r.id));
    } catch (e) {
      notice = errorText(e);
    } finally {
      busy = '';
    }
  }
  async function decide(r: MusicRequest, yes: boolean) {
    if (busy) return;
    busy = r.id;
    try {
      const n = yes ? await v1.musicApprove(r.id) : await v1.musicDecline(r.id);
      if (mine.kind === 'ready') mine = { kind: 'ready', data: mine.data.map((x) => (x.id === n.id ? n : x)) };
    } catch (e) {
      notice = errorText(e);
    } finally {
      busy = '';
    }
  }
  const stateOf = (mbid: string, list: MusicRequest[]) => asked[mbid] ?? list.find((x) => x.mbid === mbid);
  const kindName = (k: string) => (k === 'artist' ? t('Künstler') : k === 'album' ? t('Album') : t('Titel'));
</script>

{#snippet rows(list: MusicRequest[])}
  <ul class="wlist">
    {#each list as r (r.id)}
      {@const st = stateLabel(r)}
      <li class="wrow">
        <div class="wtx"><b>{r.title}</b><span class="wsub">{[kindName(r.kind), r.artist, r.userId === session.user?.id ? '' : r.userName].filter(Boolean).join(' · ')}</span>{#if r.state === 'declined' && r.error}<span class="wsub">{t('Grund: {reason}', { reason: r.error })}</span>{:else if r.errorCode === 'nobody_has_it'}<span class="wsub">{r.state === 'processing' ? t('Gerade bietet das niemand an. Der Server sucht weiter.') : t('Gerade bietet das niemand an.')}</span>{:else if r.state === 'failed' && r.error && r.error in serverEn}<span class="wsub">{t(r.error)}</span>{/if}</div>
        <span class="wstate {st.tone}">{st.text}</span>
        {#if r.state === 'pending'}<div class="wacts">
        {#if rights?.manage}
          <button class="wb go" disabled={busy !== ''} onclick={() => decide(r, true)}>{t('Freigeben')}</button>
          <button class="wb" disabled={busy !== ''} onclick={() => decide(r, false)}>{t('Ablehnen')}</button>
        {:else}
          <button class="wb" disabled={busy !== ''} aria-busy={busy === r.id} onclick={() => withdraw(r)}>{t('Zurückziehen')}</button>
        {/if}
        </div>{/if}
      </li>
    {/each}
  </ul>
{/snippet}

<div class="content" class:pad-top={!flush}>
  <form class="searchfield mw" role="search" onsubmit={(e) => e.preventDefault()}>
    <Icon name="magnifying-glass" role="menu" />
    <input type="search" bind:value={q} oninput={typed} placeholder={t('Künstler oder Album suchen')} aria-label={t('Musik suchen, die du anfragen willst')} maxlength="100" autocomplete="off" enterkeyhint="search" />
  </form>
  {#if notice}<div class="banner" role="alert">{notice}</div>{/if}
  {#if waiting.length > 0 && found.kind === 'idle'}
    <section class="wsec">
      <h2>{t('Wartet auf dich')}</h2>
      {@render rows(waiting)}
    </section>
  {/if}

  {#if rights && !rights.request}
    <!-- Without the right, or while no service is connected that could bring it. -->
    <p class="wquiet">{rights.manage ? t('Verbinde zuerst Lidarr in den Einstellungen.') : t('Du kannst gerade keine Musik anfragen. Hier siehst du, was angefragt wurde.')}</p>
  {:else if found.kind === 'busy'}
    <div class="wlist busy" aria-busy="true">{#each Array(3) as _, n (n)}<div class="msk" style="height: var(--size-music-row)"></div>{/each}</div>
  {:else if found.kind === 'failed'}
    <p class="banner" role="alert">{found.text}</p>
  {:else if found.kind === 'ready'}
    {@const list = mine.kind === 'ready' ? mine.data : []}
    {#if found.data.artists.length === 0 && found.data.albums.length === 0}
      <p class="wquiet">{t('Dazu hat MusicBrainz nichts gefunden.')}</p>
    {/if}
    {#if found.data.artists.length > 0}
      <section class="wsec">
        <h2>{t('Künstler')}</h2>
        <ul class="wlist">
          {#each found.data.artists as a (a.mbid)}
            {@const r = stateOf(a.mbid, list)}
            <li class="wrow">
              <span class="cover s-art s-rnd"><Cover name={a.name} person width={96} /></span>
              <div class="wtx"><b>{a.name}</b><span class="wsub">{[a.disambiguation, a.country].filter(Boolean).join(' · ')}</span></div>
              {#if r}<span class="wstate {stateLabel(r).tone}">{stateLabel(r).text}</span>{:else}<button class="wb" disabled={busy !== ''} aria-busy={busy === a.mbid} onclick={() => ask('artist', a.mbid, a.name)}>{t('Anfragen')}</button>{/if}
            </li>
          {/each}
        </ul>
      </section>
    {/if}
    {#if found.data.albums.length > 0}
      <section class="wsec">
        <h2>{t('Alben')}</h2>
        <ul class="wlist">
          {#each found.data.albums as a (a.mbid)}
            {@const r = stateOf(a.mbid, list)}
            <li class="wrow">
              <span class="cover s-art s-c"><Cover url={engineUrl(a.coverUrl)} name={a.title} width={96} /></span>
              <div class="wtx"><b>{a.title}</b><span class="wsub">{[a.artist, releaseType(a.primaryType), a.year].filter(Boolean).join(' · ')}</span></div>
              {#if r}<span class="wstate {stateLabel(r).tone}">{stateLabel(r).text}</span>{:else}<button class="wb" disabled={busy !== ''} aria-busy={busy === a.mbid} onclick={() => ask('album', a.mbid, a.title, a.artist)}>{t('Anfragen')}</button>{/if}
            </li>
          {/each}
        </ul>
      </section>
    {/if}
  {:else}
    {#if rights?.request && rel?.available}
      {@const fresh = rel.items.filter((r) => !stateOf(r.mbid, mine.kind === 'ready' ? mine.data : []))}
      {#if fresh.length > 0}
        <Rail title={t('Neue Alben')} hint={t('Von Künstlern in deiner Musik')}>
          {#each fresh as r (r.mbid)}<ReleaseTile release={r} canAsk={busy === ''} onask={() => ask('album', r.mbid, r.title, r.artist)} />{/each}
        </Rail>
      {/if}
    {/if}

    {#if rights?.request && top?.available && top.items.length > 0}
      <Rail title={t('Beliebte Künstler')} hint={t('Weltweit viel gehört')}>
        {#each top.items as a (a.mbid)}<ArtistTile artist={a} asked={stateOf(a.mbid, mine.kind === 'ready' ? mine.data : [])} canAsk={busy === ''} onask={() => ask('artist', a.mbid, a.name)} />{/each}
      </Rail>
    {/if}
  {/if}

  <section class="wsec">
    <h2>{rights?.manage ? t('Zuletzt angefragt') : t('Meine Anfragen')}</h2>
    <StateView state={mine.kind === 'ready' ? { kind: 'empty' } : mine} retry={load}>
      {#snippet skeleton()}<div class="msk" style="height: var(--size-music-row)"></div>{/snippet}
      {#snippet empty()}
        {#if latest.length > 0}{@render rows(latest)}{:else}<p class="wquiet">{t('Noch keine Anfragen')}</p>{/if}
      {/snippet}
    </StateView>
  </section>
</div>

<style>
  .mw {
    display: flex;
    width: 100%;
    box-sizing: border-box;
    height: var(--size-search-height);
    max-width: 560px;
    margin: 0;
  }

  .mw input {
    height: 100%;
    font: inherit;
    font-size: var(--type-row);
  }

  .busy {
    row-gap: var(--space-2);
  }

  .cover {
    flex: none;
    width: var(--size-music-bar);
    aspect-ratio: 1;
  }

  @media (max-width: 759px) {
    .mw {
      height: var(--size-field-height);
    }
  }
</style>
