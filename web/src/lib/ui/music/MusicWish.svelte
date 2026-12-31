<script lang="ts">
  import { openRequest, outAlbum, outArtist } from '../../outside-music';
  import StateView from '#lib/ui/StateView.svelte';
  import { onMount, onDestroy, untrack } from 'svelte';
  import { engineUrl, v1 } from '../../api/client';
  import { errorText } from '../../api/error-text';
  import type { MusicRequest } from '../../api/music';
  import { settle, loading, type Load } from '../../state/load';
  import { musicFlag } from '../../state/music.svelte';
  import { followMusic, put } from '../../state/music-live';
  import { session } from '../../state/session.svelte';
  import { askedWord, foundNone, maySearchAgain, mayTakeBack, sureToTakeBack, takeBackWord } from '../../music-asked';
    import { t } from '../../i18n';
  import { serverEn } from '../../i18n/said';
  import '../wish.css';
  import DeclineSheet from '../DeclineSheet.svelte';
  import Rail from '../Rail.svelte';
  import Cover from './Cover.svelte';
  import ReleaseTile from './ReleaseTile.svelte';
  import { loadReleases, cachedReleases } from '../../state/new-releases';
  import type { NewReleases, TopArtists } from '../../api/music';
  import ArtistTile from './ArtistTile.svelte';
  import { loadTopArtists, cachedTopArtists } from '../../state/top-artists';

  // The music half of Anfragen: what was asked for and how it stands, and two rows to find something. Searching is the job of the one search (MusicFind), asking that of the page behind a tile (Ask). Swiftly Wish for music.
  let { flush = false }: { flush?: boolean } = $props();
  let mine = $state<Load<MusicRequest[]>>(loading);
  let notice = $state('');
  let busy = $state('');
  const rights = $derived(musicFlag.rights);
  // Who decides finds what waits first, as in the requests of films.
  const waiting = $derived(rights?.manage && mine.kind === 'ready' ? mine.data.filter((r) => r.state === 'pending') : []);
  const latest = $derived(mine.kind === 'ready' ? (rights?.manage ? mine.data.filter((r) => r.state !== 'pending') : mine.data) : []);

  /** Counts what changed here by hand or by word of the server: an answer asked for before that is older. */
  let changes = 0;
  function change(data: MusicRequest[]) {
    changes++;
    mine = { kind: 'ready', data };
  }
  async function look() {
    let before: number;
    let data: MusicRequest[];
    do {
      before = changes;
      data = await v1.musicRequests(!musicFlag.rights?.manage);
    } while (before !== changes);
    mine = { kind: 'ready', data };
  }

  async function load() {
    mine = loading;
    // Who decides sees what everybody asked for.
    if (!musicFlag.rights) await musicFlag.refresh();
    mine = await settle(() => v1.musicRequests(!musicFlag.rights?.manage), (r) => r.length === 0 && false);
  }
  // The rows move by themselves: a state, a percent, a request somebody made just now.
  const shown = $derived(mine.kind === 'ready');
  $effect(() => {
    if (!shown) return;
    const now = () => (mine.kind === 'ready' ? mine.data : []);
    return untrack(() =>
      followMusic({
        look,
        now,
        told: (r) => change(put(now(), r, { id: session.user?.id, manage: musicFlag.rights?.manage })),
        gone: (id) => change(now().filter((r) => r.id !== id))
      })
    ).stop;
  });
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
    clearTimeout(relRetry);
  });

  async function withdraw(r: MusicRequest) {
    if (busy || !(await sureToTakeBack(r))) return;
    busy = r.id;
    notice = '';
    try {
      await v1.musicWithdraw(r.id);
      if (mine.kind === 'ready') change(mine.data.filter((x) => x.id !== r.id));
    } catch (e) {
      notice = errorText(e);
    } finally {
      busy = '';
    }
  }
  let declining = $state<MusicRequest | null>(null);
  const swap = (n: MusicRequest) => {
    if (mine.kind === 'ready') change(mine.data.map((x) => (x.id === n.id ? n : x)));
  };
  const approve = (r: MusicRequest) => doing(r, () => v1.musicApprove(r.id));
  const again = (r: MusicRequest) => doing(r, () => v1.musicRetry(r.id));
  async function doing(r: MusicRequest, run: () => Promise<MusicRequest>) {
    if (busy) return;
    busy = r.id;
    notice = '';
    try {
      swap(await run());
    } catch (e) {
      notice = errorText(e);
    } finally {
      busy = '';
    }
  }
  const stateOf = (mbid: string) => (mine.kind === 'ready' ? openRequest(mine.data, mbid) : undefined);
  /** The engine's own route for what is not here; it answers nothing where there is no picture, then the sign stays. */
  const pictureOf = (r: MusicRequest) => (r.kind === 'artist' ? `/swiftly/v1/music/artist-picture/${r.mbid}` : r.kind === 'album' ? `/swiftly/v1/music/cover/release-group/${r.mbid}` : undefined);
  /** The page of an album or an artist; a single song has none. */
  const pageOf = (r: MusicRequest) => (r.kind === 'artist' ? outArtist({ mbid: r.mbid, name: r.title, url: pictureOf(r) }) : r.kind === 'album' ? outAlbum({ mbid: r.mbid, name: r.title, artist: r.artist, url: pictureOf(r) }) : undefined);
  const who = $derived({ id: session.user?.id, manage: rights?.manage });
  /** The own way out; for what somebody else waits for there is "Ablehnen". */
  const mayLeave = (r: MusicRequest) => mayTakeBack(r, who) && !(r.state === 'pending' && r.userId !== who.id);
  const kindName = (k: string) => (k === 'artist' ? t('Künstler') : k === 'album' ? t('Album') : t('Titel'));
</script>

{#snippet rows(list: MusicRequest[])}
  <ul class="wlist">
    {#each list as r (r.id)}
      {@const st = askedWord(r)}
      {@const to = pageOf(r)}
      {@const picture = pictureOf(r)}
      <li class="wrow">
        <span class="s-art s-c" class:s-rnd={r.kind === 'artist'}><Cover url={picture ? engineUrl(picture) : undefined} name={r.title} person={r.kind === 'artist'} /></span>
        <div class="wtx">
          <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
          <svelte:element this={to ? 'a' : 'span'} class="wto" href={to}><b>{r.title}</b><span class="wsub">{[kindName(r.kind), r.artist, r.userId === session.user?.id ? '' : r.userName].filter(Boolean).join(' · ')}</span></svelte:element>{#if r.state === 'declined' && r.error}<span class="wsub">{t('Grund: {reason}', { reason: r.error })}</span>{:else if r.errorCode === 'nobody_has_it'}<span class="wsub">{foundNone(r) ? t('Gerade bietet das niemand an. Der Server sucht weiter.') : t('Gerade bietet das niemand an.')}</span>{:else if r.state === 'failed' && r.error && r.error in serverEn}<span class="wsub">{t(r.error)}</span>{/if}</div>
        <span class="wstate {st.tone}">{st.text}</span>
        {#if (r.state === 'pending' && who.manage) || maySearchAgain(r, who) || mayLeave(r)}<div class="wacts">
          {#if r.state === 'pending' && who.manage}
            <button class="wb go" disabled={busy !== ''} onclick={() => approve(r)}>{t('Freigeben')}</button>
            <button class="wb" disabled={busy !== ''} onclick={() => (declining = r)}>{t('Ablehnen')}</button>
          {/if}
          {#if maySearchAgain(r, who)}<button class="wb" disabled={busy !== ''} onclick={() => again(r)}>{t('Erneut suchen')}</button>{/if}
          {#if mayLeave(r)}<button class="wb" disabled={busy !== ''} aria-busy={busy === r.id} onclick={() => withdraw(r)}>{takeBackWord(r)}</button>{/if}
        </div>{/if}
      </li>
    {/each}
  </ul>
{/snippet}

{#if declining}{@const r = declining}<DeclineSheet decline={async (reason) => swap(await v1.musicDecline(r.id, reason))} close={() => (declining = null)} />{/if}

<div class="content" class:pad-top={!flush}>
  {#if notice}<div class="banner" role="alert">{notice}</div>{/if}
  {#if waiting.length > 0}
    <section class="wsec">
      <h2>{t('Wartet auf dich')}</h2>
      {@render rows(waiting)}
    </section>
  {/if}

  {#if rights && !rights.request}
    <!-- Without the right, or while no service is connected that could bring it. -->
    <p class="wquiet">{rights.manage ? t('Verbinde zuerst Lidarr in den Einstellungen.') : t('Du kannst gerade keine Musik anfragen. Hier siehst du, was angefragt wurde.')}</p>
  {:else}
    {#if rights?.request && rel?.available}
      {@const fresh = rel.items.filter((r) => !stateOf(r.mbid))}
      {#if fresh.length > 0}
        <Rail title={t('Neue Alben')} hint={t('Von Künstlern in deiner Musik')}>
          {#each fresh as r (r.mbid)}<ReleaseTile release={r} />{/each}
        </Rail>
      {/if}
    {/if}

    {#if rights?.request && top?.available && top.items.length > 0}
      <Rail title={t('Beliebte Künstler')} hint={t('Weltweit viel gehört')}>
        {#each top.items as a (a.mbid)}<ArtistTile artist={a} asked={stateOf(a.mbid)} />{/each}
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
  .s-art {
    width: var(--p-56);
    height: var(--p-56);
  }

  /* On a phone the state and the buttons stand under the words, beside the picture. */
  @media (max-width: 759px) {
    .wrow {
      display: grid;
      grid-template-columns: auto minmax(0, 1fr) auto;
      gap: var(--space-2) var(--space-tight-mid);
    }

    .wrow > .wacts {
      grid-column: 2 / -1;
    }
  }

  /* The side bar takes more or less of the window, so the row itself decides: the words keep their place, and buttons without room go below. */
  @media (min-width: 760px) {
    .wrow {
      flex-wrap: wrap;
    }

    .wrow > .wtx {
      min-width: var(--p-160);
    }

    .wrow > .wacts {
      margin-left: auto;
    }
  }

  .wto {
    display: flex;
    flex-direction: column;
    gap: var(--space-tight);
    min-width: 0;
  }
</style>
