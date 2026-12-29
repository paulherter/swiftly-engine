<script lang="ts">
  import { page } from '$app/state';
  import { v1 } from '#lib/api/client';
  import type { MixCard, TrackRow } from '#lib/api/music';
  import { t } from '#lib/i18n';
  import { songCount } from '#lib/music-library-rules';
  import { mixName } from '#lib/music-radio';
  import { openMenu } from '#lib/parts/menu';
  import { frame } from '#lib/state/frame.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { loading, settle, type Load } from '#lib/state/load';
  import { playAll } from '#lib/ui/music/actions';
  import Detail from '#lib/ui/music/Detail.svelte';
  import Page from '#lib/ui/music/Page.svelte';
  import { addToPlaylist } from '#lib/ui/music/Plus.svelte';
  import { playLast, playNext } from '#lib/ui/music/song-menu';
  import Songs from '#lib/ui/music/Songs.svelte';

  // One of today's mixes.
  let view = $state<Load<{ card?: MixCard; tracks: TrackRow[] }>>(loading);
  const id = $derived(page.params.id ?? '');
  async function load() {
    const i = id;
    const next = await settle(async () => {
      const [cards, tracks] = await Promise.all([v1.musicMixes(), v1.musicMix(i)]);
      return { card: cards.find((c) => c.id === i), tracks };
    });
    if (i === id) view = next;
  }
  $effect(() => {
    void id;
    view = loading;
    void load();
  });
  const name = $derived(view.kind === 'ready' && view.data.card ? mixName(view.data.card) : t('Mix'));
  $effect(() => void (frame.title = name));
  stands(() => {
    if (view.kind !== 'ready') return undefined;
    const cover = view.data.card?.cover ?? view.data.tracks[0]?.cover;
    return cover ? { kind: 'cover', cover } : { kind: 'plain' };
  });
</script>

<svelte:head><title>{name} · Swiftly</title></svelte:head>

<Page {view} retry={load}>
  {#snippet ready(d)}
    <Detail
      title={name}
      cover={d.card?.cover ?? d.tracks[0]?.cover}
      facts={songCount(d.tracks.length)}
      play={d.tracks.length ? () => playAll(d.tracks, `mix:${id}`) : undefined}
      shuffle={() => playAll(d.tracks, `mix:${id}`, true)}
      more={(b) => openMenu(b, { title: name, rows: [{ n: 'next', label: t('Als Nächstes'), pick: () => playNext(d.tracks) }, { n: 'queue', label: t('Ans Ende der Warteschlange'), pick: () => playLast(d.tracks) }, 'line', { n: 'plus', label: t('Zu Playlist hinzufügen'), pick: () => addToPlaylist(d.tracks.map((x) => x.id)) }] })}
    >
      <Songs tracks={d.tracks} source="mix:{id}" />
    </Detail>
  {/snippet}
</Page>
