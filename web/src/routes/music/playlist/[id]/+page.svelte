<script lang="ts">
  import { page } from '$app/state';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { ApiError, v1 } from '#lib/api/client';
  import type { MusicPlaylist, TrackRow } from '#lib/api/music';
  import { duration } from '#lib/format';
  import { t } from '#lib/i18n';
  import { songCount } from '#lib/music-library-rules';
  import { ask } from '#lib/parts/ask';
  import Btn from '#lib/parts/Btn.svelte';
  import { openMenu } from '#lib/parts/menu';
  import State from '#lib/parts/State.svelte';
  import { toast } from '#lib/parts/toast';
  import { moved } from '#lib/reorder-rules';
  import { frame } from '#lib/state/frame.svelte';
  import { stands } from '#lib/state/ground.svelte';
  import { allOf, changed, joined, PART, restOf } from '#lib/long-list';
  import { musicList } from '#lib/pages';
  import { MissingOf } from '#lib/state/missing-songs.svelte';
  import { Visit } from '#lib/state/visit.svelte';
  import { libraryChanged } from '#lib/state/music-library.svelte';
  import NameSheet from '#lib/ui/NameSheet.svelte';
  import { playAll } from '#lib/ui/music/actions';
  import Detail from '#lib/ui/music/Detail.svelte';
  import MissingBar from '#lib/ui/music/MissingBar.svelte';
  import More from '#lib/ui/music/More.svelte';
  import Movable from '#lib/ui/music/Movable.svelte';
  import Page from '#lib/ui/music/Page.svelte';
  import { playLast, playNext } from '#lib/ui/music/song-menu';
  import Songs from '#lib/ui/music/Songs.svelte';

  // An own playlist: its songs with cover and album. "Bearbeiten" turns the rows into ones that can be moved and taken out.
  let editing = $state(false);
  let naming = $state(false);
  const visit = new Visit(musicList, () => page.params.id ?? '', () => (editing = false));
  const view = $derived(visit.view);
  const id = $derived(visit.id);
  const list = $derived(view.kind === 'ready' ? view.data.playlist : undefined);
  $effect(() => { if (list) frame.title = list.name; });
  stands(() => (list ? (list.cover ? { kind: 'cover', cover: list.cover } : { kind: 'plain' }) : undefined));

  // Songs of an imported file that are not here. They keep their place between the others.
  const imported = $derived(view.kind === 'ready' && view.data.playlist.id === id && !!view.data.imported);
  const missing = new MissingOf(() => id, () => imported, () => {
    // A long list that was read on stays as it is: to start again would throw the reader back.
    if (visit.view.kind !== 'ready' || visit.view.data.tracks.length <= PART) void visit.load();
  });
  const gone = $derived(missing.now.songs);
  async function dropGone(song: string) {
    missing.now = { ...missing.now, songs: gone.filter((g) => g.id !== song) };
    try {
      await v1.dropMissing(id, [song]);
    } catch {
      void toast(t('Das hat nicht geklappt'), 'warn');
    }
    void missing.look();
  }

  let growing = false;
  /** The next part, once the end of the list is near. */
  async function more() {
    const d = view.kind === 'ready' ? view.data : undefined;
    if (growing || !d?.nextAfter) return;
    growing = true;
    const of = id;
    try {
      const next = await v1.musicPlaylist(of, { limit: PART, after: d.nextAfter });
      if (of === visit.id && visit.view.kind === 'ready' && visit.view.data.nextAfter === d.nextAfter) visit.put(joined(visit.view.data, next));
    } catch (e) {
      // The song it would go on behind was taken out somewhere else.
      if (of === visit.id && e instanceof ApiError && e.code === 'not_found') void visit.load();
    } finally {
      growing = false;
    }
  }
  const later = (d: MusicPlaylist, then: (l: TrackRow[]) => void) => void allOf(id, d).then(then, () => void toast(t('Das hat nicht geklappt'), 'warn'));

  /** Shown at once; when the server does not take it, what the server has comes back. */
  async function change(d: MusicPlaylist, next: Pick<MusicPlaylist, 'tracks' | 'entryIds'>, call: () => Promise<unknown>) {
    visit.put(changed(d, next));
    try {
      await call();
      libraryChanged();
      if (gone.length) void missing.look();
    } catch {
      void toast(t('Das hat nicht geklappt'), 'warn');
      void visit.load();
    }
  }
  const move = (d: MusicPlaylist, entry: string, to: number) => {
    const from = d.entryIds.indexOf(entry);
    if (from >= 0) void change(d, { tracks: moved(d.tracks, from, to), entryIds: moved(d.entryIds, from, to) }, () => v1.moveEntry(id, entry, to));
  };
  const drop = (d: MusicPlaylist, entry: string) => {
    const at = d.entryIds.indexOf(entry);
    if (at >= 0) void change(d, { tracks: d.tracks.filter((_, i) => i !== at), entryIds: d.entryIds.filter((x) => x !== entry) }, () => v1.removeFromPlaylist(id, [entry]));
  };
  async function rename(name: string) {
    await v1.renamePlaylist(id, name);
    if (view.kind === 'ready') visit.put({ ...view.data, playlist: { ...view.data.playlist, name } });
    libraryChanged();
  }
  async function remove(name: string) {
    if (!(await ask(t('„{name}“ löschen?', { name }), t('Löschen'), { text: t('Die Songs bleiben auf dem Server.') }))) return;
    try {
      await v1.deletePlaylist(id);
    } catch (e) {
      if (!(e instanceof ApiError && e.code === 'not_found')) return void toast(t('Das hat nicht geklappt'), 'warn');
    }
    libraryChanged();
    await goto(resolve('/music/library'), { replace: true });
    void toast(t('Playlist gelöscht'));
  }
  const menu = (b: HTMLElement, d: MusicPlaylist) =>
    openMenu(b, {
      title: d.playlist.name,
      rows: [
        ...(d.tracks.length
          ? ([{ n: 'next', label: t('Als Nächstes'), pick: () => later(d, playNext) }, { n: 'queue', label: t('Ans Ende der Warteschlange'), pick: () => later(d, playLast) }, 'line', { n: 'sort', label: t('Bearbeiten'), pick: () => (editing = true) }] as const)
          : []),
        { n: 'pencil', label: t('Umbenennen'), pick: () => (naming = true) },
        { n: 'trash', label: t('Löschen'), warn: true, pick: () => void remove(d.playlist.name) }
      ]
    });
</script>

<svelte:head><title>{list?.name ?? t('Playlist')} · Swiftly</title></svelte:head>

<Page {view} of={visit.id} retry={visit.load}>
  {#snippet ready(d)}
    <Detail
      title={d.playlist.name}
      cover={d.playlist.cover}
      facts={[songCount(d.playlist.trackCount), d.playlist.durationMs ? duration(d.playlist.durationMs) : ''].filter(Boolean).join(' · ')}
      source={`playlist:${id}`}
      play={d.tracks.length ? () => playAll(d.tracks, `playlist:${id}`, false, restOf(id, d)) : undefined}
      shuffle={() => playAll(d.tracks, `playlist:${id}`, true, restOf(id, d))}
      more={(b) => menu(b, d)}
    >
      {#if gone.length && !editing}<MissingBar playlist={id} missing={missing.now} changed={() => missing.look()} />{/if}
      {#if !d.tracks.length && !gone.length}
        <State n="music" title={t('Noch keine Songs')} text={t('Das Plus neben einem Song bringt ihn hierher.')} />
      {:else if editing}
        <div class="s-editing">
          <div class="s-done"><Btn kind="side" compact onclick={() => (editing = false)}>{t('Fertig')}</Btn></div>
          <Movable rows={d.tracks.map((track, i) => ({ id: d.entryIds[i], track }))} onmove={(e, to) => move(d, String(e), to)} onremove={(e) => drop(d, String(e))} />
          {#if d.nextAfter}<More at={d.tracks.length} {more} />{/if}
        </div>
      {:else}
        <Songs tracks={d.tracks} rest={restOf(id, d)} source="playlist:{id}" {gone} goneMore={!!d.nextAfter} goneMenu={(g) => [{ n: 'minus', label: t('Aus dieser Playlist entfernen'), pick: () => void dropGone(g.id) }]} rowKey={(_, i) => d.entryIds[i]} extra={(i) => [{ n: 'minus', label: t('Aus dieser Playlist entfernen'), pick: () => drop(d, d.entryIds[i]) }]} />
        {#if d.nextAfter}<More at={d.tracks.length} {more} />{/if}
      {/if}
    </Detail>
  {/snippet}
</Page>
{#if naming && list}<NameSheet title={t('Umbenennen')} initial={list.name} action={t('Sichern')} save={rename} close={() => (naming = false)} />{/if}
