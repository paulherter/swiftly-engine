<script lang="ts">
  import { openRequest, outAlbum, outArtist } from '../../outside-music';
  import StateView from '#lib/ui/StateView.svelte';
  import { onMount, onDestroy, untrack } from 'svelte';
  import { engineUrl, v1 } from '../../api/client';
  import { errorText } from '../../api/error-text';
  import type { MusicRequest } from '../../api/music';
  import { settle, loading, type Load } from '../../state/load';
  import { releaseType } from '../../music-rules';
  import { musicFlag } from '../../state/music.svelte';
  import { followMusic, put } from '../../state/music-live';
  import { session } from '../../state/session.svelte';
  import { askedWord, maySearchAgain, mayTakeBack, sureToTakeBack, takeBackWord, whyNot, withOthers } from '../../music-asked';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { page } from '$app/state';
  import type { Deletion } from '../../api/types';
  import { deletionRows, deletionWord, isMusic } from '../../deletions';
  import { queryParam } from '../../format';
  import { toast } from '../../parts/toast';
  import { searchedWord } from '../../requests';
  import { events } from '../../state/events';
  import { features } from '../../state/features.svelte';
  import AskedCard from '../AskedCard.svelte';
  import DeletionSheet from '../DeletionSheet.svelte';
  import { t } from '../../i18n';
  import '../wish.css';
  import DeclineSheet from '../DeclineSheet.svelte';
  import AskedFace from '../AskedFace.svelte';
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
  /** Who decides and who may see what others asked for read everybody's. */
  const everybody = $derived(!!rights?.manage || !!rights?.view);
  // Who decides finds what waits first, as in the requests of films.
  const waiting = $derived(rights?.manage && mine.kind === 'ready' ? mine.data.filter((r) => r.state === 'pending') : []);
  /** The rows to find something come with the list above them, or it would push them down. */
  const settled = $derived(mine.kind !== 'loading');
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
      data = await v1.musicRequests(!everybody);
    } while (before !== changes);
    mine = { kind: 'ready', data };
  }

  async function load() {
    mine = loading;
    if (!musicFlag.rights) await musicFlag.refresh();
    mine = await settle(() => v1.musicRequests(!everybody), (r) => r.length === 0 && false);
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
        told: (r) => change(put(now(), r, { id: session.user?.id, manage: everybody })),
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

  // Wishes for music to be deleted, above the requests of the same kind.
  let wishes = $state.raw<Deletion[]>([]);
  const dels = $derived(deletionRows(wishes.filter(isMusic), !!rights?.manage));
  const delNames = $derived(wishes.some((d) => d.people?.some((p) => p.userId !== session.user?.id)));
  async function loadWishes() {
    await features.known();
    if (!features.deleteRequests) return;
    // The open ones can be old: they are never behind the newest of all.
    const l = await Promise.all([v1.deletions('open'), v1.deletions()]).catch(() => null);
    if (l) wishes = l.flat();
  }
  onMount(() => {
    void loadWishes();
    return events.on('delete_request', () => void loadWishes());
  });
  let openId = $state('');
  // ?d=<id>: a notice leads here.
  // Only an address that names one opens it: the address of a window that was just closed goes a moment later.
  $effect(() => {
    const d = queryParam(page.url, 'd');
    if (d) openId = d;
  });
  const opened = $derived(wishes.find((d) => d.id === openId && isMusic(d)));
  function shut() {
    openId = '';
    if (queryParam(page.url, 'd')) void goto(resolve('/music/requests'), { replace: true, reset: false });
  }
  function decided(d: Deletion | null) {
    if (d) void toast(deletionWord(d).text, 'check');
    void loadWishes();
  }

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
  const pictureOf = (r: MusicRequest) => (r.kind === 'artist' ? `/swiftly/v1/music/artist-picture/${r.mbid}` : r.kind === 'album' ? `/swiftly/v1/music/cover/release-group/${r.mbid}` : (r.songFrom?.coverUrl ?? r.coverUrl));
  /** The page of an album or an artist; a single song has none. */
  const pageOf = (r: MusicRequest) => (r.kind === 'artist' ? outArtist({ mbid: r.mbid, name: r.title, url: pictureOf(r) }) : r.kind === 'album' ? outAlbum({ mbid: r.mbid, name: r.title, artist: r.artist, url: pictureOf(r) }) : undefined);
  const who = $derived({ id: session.user?.id, manage: rights?.manage });
  /** The own way out; for what somebody else waits for there is "Ablehnen". */
  const mayLeave = (r: MusicRequest) => mayTakeBack(r, who) && !(r.state === 'pending' && r.userId !== who.id);
  const kindName = (r: MusicRequest) => (r.kind === 'artist' ? t('Künstler') : r.kind === 'album' ? releaseType(r.primaryType) || t('Album') : t('Song'));
  /** Somebody else asks here too: then every card says who. */
  const names = $derived(mine.kind === 'ready' && mine.data.some((r) => r.userId !== session.user?.id));
  /** Where it stands, and of a long search when it last ran. */
  const lineOf = (r: MusicRequest) => {
    const { text, tone } = askedWord(r);
    return { text: searchedWord(r) || text, tone, seasons: [] };
  };
  /** Why it did not come, or what comes along with a song. */
  const noteOf = (r: MusicRequest) => (r.state === 'declined' && r.error ? t('Grund: {reason}', { reason: r.error }) : whyNot(r) || withOthers(r));
</script>

{#snippet rows(list: MusicRequest[], bins: Deletion[], role?: 'listitem')}
  {#each [...list, ...bins].sort((a, b) => b.createdAt - a.createdAt) as r (r.id)}
    {#if 'itemId' in r}
    <div class="wrow s-card s-c" {role}><AskedCard bare deletion={r} names={delNames} pick={() => (openId = r.id)} /></div>
    {:else}
    {@const art = pictureOf(r)}
    <div class="wrow s-card s-c" {role}>
      <AskedFace bare square title={r.title} sub={[kindName(r), r.artist].filter(Boolean).join(' · ')} lines={[lineOf(r)]} note={noteOf(r)} people={names && r.userId && r.userName ? [{ id: r.userId, name: r.userName, picture: false }] : []} at={r.createdAt} progress={r.state === 'processing' ? r.progress : 0} href={pageOf(r)}>
        {#snippet picture()}<span class="s-art s-c" class:s-rnd={r.kind === 'artist'}><Cover url={art ? engineUrl(art) : undefined} name={r.title} person={r.kind === 'artist'} /></span>{/snippet}
      </AskedFace>
      {#if (r.state === 'pending' && who.manage) || maySearchAgain(r, who) || mayLeave(r)}<div class="wacts">
        {#if r.state === 'pending' && who.manage}
          <button class="wb go" disabled={busy !== ''} onclick={() => approve(r)}>{t('Freigeben')}</button>
          <button class="wb" disabled={busy !== ''} onclick={() => (declining = r)}>{t('Ablehnen')}</button>
        {/if}
        {#if maySearchAgain(r, who)}<button class="wb" disabled={busy !== ''} onclick={() => again(r)}>{t('Erneut suchen')}</button>{/if}
        {#if mayLeave(r)}<button class="wb" disabled={busy !== ''} aria-busy={busy === r.id} onclick={() => withdraw(r)}>{takeBackWord(r)}</button>{/if}
      </div>{/if}
    </div>
    {/if}
  {/each}
{/snippet}

{#if opened}{@const d = opened}<DeletionSheet deletion={d} manage={!!rights?.manage} changed={decided} close={shut} />{/if}
{#if declining}{@const r = declining}<DeclineSheet decline={async (reason) => swap(await v1.musicDecline(r.id, reason))} close={() => (declining = null)} />{/if}

<div class="content" class:pad-top={!flush}>
  {#if notice}<div class="banner" role="alert">{notice}</div>{/if}
  {#if waiting.length + dels.waiting.length > 0}
    <section class="wsec">
      <h2>{t('Wartet auf dich')}</h2>
      <div class="wlist" role="list">{@render rows(waiting, dels.waiting, 'listitem')}</div>
    </section>
  {/if}

  {#if rights && !rights.request}
    <!-- Without the right, or while no service is connected that could bring it. -->
    <p class="wquiet">{rights.manage ? t('Verbinde zuerst Lidarr in den Einstellungen.') : t('Du kannst gerade keine Musik anfragen. Hier siehst du, was angefragt wurde.')}</p>
  {/if}

  <!-- As for films: the own ones first, and however many they are, what there is to find stays one row further. -->
  {#if mine.kind === 'ready' && latest.length + dels.latest.length > 0}
    <Rail title={t('Zuletzt angefragt')} shape="land">{@render rows(latest, dels.latest)}</Rail>
  {:else if mine.kind !== 'ready' || waiting.length + dels.waiting.length === 0}
    <section class="wsec">
      <h2>{t('Zuletzt angefragt')}</h2>
      <StateView state={mine.kind === 'ready' ? { kind: 'empty' } : mine} retry={load}>
        {#snippet skeleton()}<div class="msk wait"></div>{/snippet}
        {#snippet empty()}<p class="wquiet">{t('Noch keine Anfragen')}</p>{/snippet}
      </StateView>
    </section>
  {/if}

  {#if settled && rights?.request && rel?.available}
    {@const fresh = rel.items.filter((r) => !stateOf(r.mbid))}
    {#if fresh.length > 0}
      <Rail title={t('Neu erschienen')} hint={t('Von Künstlern in deiner Musik')}>
        {#each fresh as r (r.mbid)}<ReleaseTile release={r} />{/each}
      </Rail>
    {/if}
  {/if}

  {#if settled && rights?.request && top?.available && top.items.length > 0}
    <Rail title={t('Beliebte Künstler')} hint={t('Weltweit viel gehört')}>
      {#each top.items as a (a.mbid)}<ArtistTile artist={a} asked={stateOf(a.mbid)} />{/each}
    </Rail>
  {/if}
</div>

<style>
  /* as high as a card with its button */
  .wait {
    --r: var(--r-l);

    height: calc(var(--p-88) + var(--p-36) + 3 * var(--p-8));
  }

  .wlist {
    grid-template-columns: repeat(auto-fill, minmax(min(var(--p-341), 100%), 1fr));
    gap: var(--p-12);
    align-items: stretch;
  }

  .wrow {
    --r: var(--r-l);

    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: var(--p-8);
    padding: var(--p-8);
    border: 0;
  }

  .wrow > .wacts {
    margin-top: auto;
  }

  .s-art {
    display: block;
    width: 100%;
    height: 100%;
  }
</style>
