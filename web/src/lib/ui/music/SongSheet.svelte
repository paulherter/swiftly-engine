<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { ApiError, engineUrl, v1 } from '../../api/client';
  import type { MusicRequest, OutSong } from '../../api/music';
  import { errorText } from '../../api/error-text';
  import { t } from '../../i18n';
  import { releaseType } from '../../music-rules';
  import { askedWord, withOthers, maySearchAgain, mayTakeBack } from '../../music-asked';
  import { mayAskAgain, outAlbum, requestOf, songAskWord, standing } from '../../outside-music';
  import { askNow } from '../../requests';
  import Sheet from '../../parts/Sheet.svelte';
  import { musicFlag } from '../../state/music.svelte';
  import { session } from '../../state/session.svelte';
  import { followMusic } from '../../state/music-live';
  import { newer } from '../../state/request-live';
  import { askedOf, asking, told as say } from '../../state/song-asks.svelte';
  import Ask from './Ask.svelte';
  import Cover from './Cover.svelte';
  import Names from './Names.svelte';

  // A song that is not here: who sings it, which single or album brings it, and the button that asks for exactly that.
  let { song, close }: { song: OutSong; close: () => void } = $props();
  let found = $state.raw<OutSong>();
  let problem = $state('');
  let list = $state.raw<MusicRequest[]>([]);
  const s = $derived(found ?? song);
  // The button never changes under a finger: what the row said stands, unless there is nothing left to ask for.
  const ask = $derived(s.ask && (song.ask ?? s.ask));
  const row = $derived(ask && requestOf(list, ask.mbid));
  const ref = $derived.by(() => {
    const known = askedOf({ mbid: song.mbid, requested: s.requested });
    const now = standing(known, row);
    return now && { ...now, songFrom: known?.songFrom ?? row?.songFrom };
  });
  /** Counts what changed by hand or by word of the server: an answer asked for before that is older. */
  let changes = 0;

  async function look() {
    const before = changes;
    const at = asking();
    const [next, mine] = await Promise.all([v1.outSong(song.mbid), v1.musicRequests(!musicFlag.rights?.manage).catch(() => null)]);
    if (before !== changes) return;
    found = next;
    if (mine) list = mine;
    say(song.mbid, next.requested ?? null, at);
  }
  function load() {
    problem = '';
    look().catch((e) => (problem = e instanceof ApiError && e.kind === 'server' && e.code === 'not_found' ? t('Zu diesem Song ist keine Single und kein Album bekannt.') : errorText(e)));
  }
  function took(r: MusicRequest | null) {
    changes++;
    list = [...(r ? [r] : []), ...list.filter((x) => x.mbid !== ask?.mbid)];
    say(song.mbid, r);
  }
  onMount(() => {
    load();
    return followMusic({
      look,
      now: () => (ref ? [ref] : []),
      told: (r) => {
        if (r.mbid !== ask?.mbid) return;
        if (r.state === 'available' || r.state === 'partially_available') return void look().catch(() => {});
        took(newer(row, r));
      },
      gone: (was) => {
        if (ref?.id === was) took(null);
      }
    }).stop;
  });
  const over = $derived(!ref || mayAskAgain(ref));
  const who = $derived({ id: session.user?.id, manage: musicFlag.rights?.manage });
  const asks = $derived(!!ask && (over ? !!musicFlag.rights?.request : !!row && row.id === ref?.id && (maySearchAgain(row, who) || mayTakeBack(row, who))));
  const album = $derived(ask?.kind === 'album' ? ask : undefined);
  const type = $derived(album && releaseType(album.type));
  const way = $derived(album && outAlbum({ mbid: album.mbid, name: album.title, artist: album.artist, artistMbid: s.artists[0]?.mbid, type: album.type, url: s.coverUrl }));
</script>

{#snippet foot()}
  {#if ask}<Ask foot kind={ask.kind} mbid={ask.mbid} title={ask.title} artist={ask.artist} cover={ask.kind === 'track' ? s.coverUrl : undefined} request={ref} {row} word={songAskWord({ ask })} changed={took} {look} />
  {:else if s.libraryAlbumId}<button type="button" onclick={() => (close(), goto(resolve('/music/album/[id]', { id: s.libraryAlbumId! })))}>{t('Zum Album')}</button>
  {:else if problem}<button type="button" onclick={load}>{t('Nochmal versuchen')}</button>
  {:else}<button type="button" disabled aria-busy="true">{askNow()}</button>{/if}
{/snippet}

<Sheet title={s.title} {close} end={asks || (!ask && (s.libraryAlbumId || problem || !found)) ? foot : undefined}>
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="who" onclick={(e) => (e.target as Element).closest('a') && close()}>
    <span class="s-art s-c"><Cover url={s.coverUrl ? engineUrl(s.coverUrl) : undefined} next={s.coverFallbackUrl && engineUrl(s.coverFallbackUrl)} name={s.title} width={160} /></span>
    <span class="words">
      <span><Names people={s.artists} /></span>
      <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
      {#if album}<small>{[type, album.year].filter(Boolean).join(' · ')}{type || album.year ? ' · ' : ''}<a href={way}>{album.title}</a></small>{/if}
    </span>
  </div>
  {#if ask && (ref || musicFlag.rights?.request)}
    {#if ref}<p class="s-say" role="status">{[askedWord(ref).text, withOthers(ref)].filter(Boolean).join(' ')}</p>
    {:else if s.coming}<p class="s-say">{t('Der Song kommt schon mit {name}. Das ist angefragt.', { name: s.coming.title })}</p>{/if}
  {:else if s.libraryAlbumId}<p class="s-say">{t('Das Album dazu ist auf deinem Server.')}</p>
  {:else if problem}<p class="s-say">{problem}</p>
  {:else if found}<p class="s-say">{found.track ? t('Der Song ist jetzt auf deinem Server.') : t('Zu diesem Song ist keine Single und kein Album bekannt.')}</p>{/if}
</Sheet>

<style>
  .who {
    padding: 0 var(--p-20) var(--p-12);
    display: flex;
    align-items: center;
    gap: var(--p-16);
  }

  .who .s-art {
    --r: var(--p-10);

    flex: none;
    width: var(--p-88);
    height: var(--p-88);
  }

  .words {
    display: grid;
    gap: var(--p-4);
    min-width: 0;
    font-size: var(--p-15);
    line-height: var(--p-20);
    overflow-wrap: anywhere;
  }

  .words small {
    font-size: var(--p-13);
    line-height: var(--p-18);
    color: var(--color-text-secondary);
  }

  .words :global(a) {
    text-decoration: underline;
    text-decoration-color: var(--color-text-tertiary);
    text-underline-offset: 3px;
  }
</style>
