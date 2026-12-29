<script lang="ts">
  import { page } from '$app/state';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { ApiError, v1 } from '#lib/api/client';
  import type { MusicPlaylist } from '#lib/api/music';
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
  import { loading, settle, type Load } from '#lib/state/load';
  import { libraryChanged } from '#lib/state/music-library.svelte';
  import NameSheet from '#lib/ui/NameSheet.svelte';
  import { playAll } from '#lib/ui/music/actions';
  import Detail from '#lib/ui/music/Detail.svelte';
  import Movable from '#lib/ui/music/Movable.svelte';
  import Page from '#lib/ui/music/Page.svelte';
  import { playLast, playNext } from '#lib/ui/music/song-menu';
  import Songs from '#lib/ui/music/Songs.svelte';

  // An own playlist: its songs with cover and album. "Bearbeiten" turns the rows into ones that can be moved and taken out.
  let view = $state<Load<MusicPlaylist>>(loading);
  let editing = $state(false);
  let naming = $state(false);
  const id = $derived(page.params.id ?? '');
  async function load() {
    const i = id;
    const next = await settle(() => v1.musicPlaylist(i));
    if (i === id) view = next;
  }
  $effect(() => {
    void id;
    view = loading;
    editing = false;
    void load();
  });
  const list = $derived(view.kind === 'ready' ? view.data.playlist : undefined);
  $effect(() => { if (list) frame.title = list.name; });
  stands(() => (list ? (list.cover ? { kind: 'cover', cover: list.cover } : { kind: 'plain' }) : undefined));

  /** Shown at once; when the server does not take it, what the server has comes back. */
  async function change(d: MusicPlaylist, next: Pick<MusicPlaylist, 'tracks' | 'entryIds'>, call: () => Promise<unknown>) {
    view = { kind: 'ready', data: { ...d, ...next, playlist: { ...d.playlist, trackCount: next.tracks.length, durationMs: next.tracks.reduce((n, x) => n + (x.durationMs ?? 0), 0) } } };
    try {
      await call();
      libraryChanged();
    } catch {
      void toast(t('Das hat nicht geklappt'), 'warn');
      void load();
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
    if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, playlist: { ...view.data.playlist, name } } };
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
          ? ([{ n: 'next', label: t('Als Nächstes'), pick: () => playNext(d.tracks) }, { n: 'queue', label: t('Ans Ende der Warteschlange'), pick: () => playLast(d.tracks) }, 'line', { n: 'sort', label: t('Bearbeiten'), pick: () => (editing = true) }] as const)
          : []),
        { n: 'pencil', label: t('Umbenennen'), pick: () => (naming = true) },
        { n: 'trash', label: t('Löschen'), warn: true, pick: () => void remove(d.playlist.name) }
      ]
    });
</script>

<svelte:head><title>{list?.name ?? t('Playlist')} · Swiftly</title></svelte:head>

<Page {view} retry={load}>
  {#snippet ready(d)}
    <Detail
      title={d.playlist.name}
      cover={d.playlist.cover}
      facts={[songCount(d.playlist.trackCount), d.playlist.durationMs ? duration(d.playlist.durationMs) : ''].filter(Boolean).join(' · ')}
      play={d.tracks.length ? () => playAll(d.tracks, `playlist:${id}`) : undefined}
      shuffle={() => playAll(d.tracks, `playlist:${id}`, true)}
      more={(b) => menu(b, d)}
    >
      {#if !d.tracks.length}
        <State n="music" title={t('Noch keine Songs')} text={t('Das Plus neben einem Song bringt ihn hierher.')} />
      {:else if editing}
        <div class="s-editing">
          <div class="s-done"><Btn kind="side" compact onclick={() => (editing = false)}>{t('Fertig')}</Btn></div>
          <Movable rows={d.tracks.map((track, i) => ({ id: d.entryIds[i], track }))} onmove={(e, to) => move(d, String(e), to)} onremove={(e) => drop(d, String(e))} />
        </div>
      {:else}
        <Songs tracks={d.tracks} source="playlist:{id}" rowKey={(_, i) => d.entryIds[i]} extra={(i) => [{ n: 'minus', label: t('Aus dieser Playlist entfernen'), pick: () => drop(d, d.entryIds[i]) }]} />
      {/if}
    </Detail>
  {/snippet}
</Page>
{#if naming && list}<NameSheet title={t('Umbenennen')} initial={list.name} action={t('Sichern')} save={rename} close={() => (naming = false)} />{/if}
