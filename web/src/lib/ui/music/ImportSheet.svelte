<script lang="ts">
  import { onDestroy } from 'svelte';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { v1 } from '../../api/client';
  import { errorText } from '../../api/error-text';
  import type { ImportPreview, UnsureSong } from '../../api/playlists';
  import { t } from '../../i18n';
  import { clock } from '../../music-rules';
  import Field from '../../parts/Field.svelte';
  import Lab from '../../parts/Lab.svelte';
  import { openMenu } from '../../parts/menu';
  import Row from '../../parts/Row.svelte';
  import Sheet from '../../parts/Sheet.svelte';
  import Sign from '../../parts/Sign.svelte';
  import { counted, decoded, FILE_MAX, inTurn, suggested } from '../../song-file';
  import { songsCame } from '../../state/missing-songs.svelte';
  import { libraryChanged } from '../../state/music-library.svelte';
  import PickRow from '../PickRow.svelte';

  // A playlist from the file of another service: pick or drop the file, look at what it comes to, make it. Of the songs that could
  // be something else the person says which one it is; only so many of them are drawn at first.
  let { close }: { close: () => void } = $props();
  const PART = 40;
  const uid = $props.id();
  let picker: HTMLInputElement | undefined = $state();
  let file: { fileName: string; text: string } | undefined;
  let got = $state.raw<ImportPreview>();
  let name = $state('');
  let into = $state<'new' | 'before'>('new');
  let picks = $state<Record<string, string>>({});
  let drawn = $state(PART);
  let over = $state(false);
  let busy = $state(false);
  let problem = $state('');
  let open = true;
  onDestroy(() => (open = false));
  const here = () => open;

  const adding = $derived(into === 'before' && !!got?.before);
  const unsure = $derived(got ? got.uncertain.filter((u) => !adding || u.isNew) : []);
  const count = $derived(got ? counted(adding && got.before ? got.before : got, got.uncertain, picks, adding) : { found: 0, missing: 0 });
  const to = (u: UnsureSong) => picks[u.index] ?? suggested(u);
  const line = (s: { artist: string; album?: string | null; durationMs?: number | null }) => [s.artist, s.album, s.durationMs ? clock(s.durationMs) : ''].filter(Boolean).join(' · ');

  async function work(what: () => Promise<void>) {
    if (busy) return;
    busy = true;
    problem = '';
    try {
      await what();
    } catch (e) {
      problem = errorText(e);
    } finally {
      busy = false;
    }
  }
  async function look(list: number) {
    if (!file) return;
    const sent = file;
    const p = await inTurn(() => v1.previewImport({ ...sent, list }), here);
    got = p;
    name = p.name;
    into = p.before ? 'before' : 'new';
    picks = {};
    drawn = PART;
  }
  const take = (f?: File) =>
    f &&
    work(async () => {
      if (f.size > FILE_MAX) return void (problem = t('Die Datei ist zu groß.'));
      file = { fileName: f.name, text: decoded(await f.arrayBuffer()) };
      await look(0);
    });
  function dropped(e: DragEvent) {
    e.preventDefault();
    over = false;
    void take(e.dataTransfer?.files[0]);
  }
  const choose = (b: HTMLElement, u: UnsureSong) =>
    openMenu(b, {
      title: u.title,
      sub: line(u),
      rows: [
        ...u.options.map((o) => ({ label: o.title, dev: line(o), on: to(u) === o.id, pick: () => (picks[u.index] = o.id) })),
        'line',
        { label: t('Nicht auf deinem Server'), on: to(u) === 'missing', pick: () => (picks[u.index] = 'missing') },
        { label: t('Weglassen'), on: to(u) === 'out', pick: () => (picks[u.index] = 'out') }
      ]
    });
  const chosen = (u: UnsureSong) => (to(u) === 'missing' ? t('Fehlt') : to(u) === 'out' ? t('Weglassen') : (u.options.find((o) => o.id === to(u))?.title ?? ''));
  const make = (e: SubmitEvent) => {
    e.preventDefault();
    void work(async () => {
      if (!file || !got) return;
      const body = { ...file, list: got.list, name: name.trim(), picks: Object.fromEntries(got.uncertain.map((u) => [u.index, to(u)])), ...(adding && got.before ? { into: got.before.playlistId } : {}) };
      const r = await inTurn(() => v1.importPlaylist(body), here);
      libraryChanged();
      songsCame(r.playlistId);
      close();
      await goto(resolve('/music/playlist/[id]', { id: r.playlistId }));
    });
  };
</script>

<!-- A file that misses the sheet must not open in place of the page. -->
<svelte:window ondragover={(e) => (e.preventDefault(), (over = true))} ondragleave={(e) => { if (!e.relatedTarget) over = false; }} ondrop={dropped} />

<Sheet title={t('Playlist importieren')} {close}>
  <input hidden type="file" accept=".csv,.json,.m3u,.m3u8,.txt,.tsv,text/*,application/json" bind:this={picker} onchange={(e) => (void take(e.currentTarget.files?.[0]), (e.currentTarget.value = ''))} />
  <div class:over>
    {#if !got}
      <Row n="doc" title={t('Datei auswählen')} sub="CSV, JSON, M3U, TXT" disabled={busy} aria-busy={busy} onclick={() => picker?.click()} />
      <a class="s-srow" href="https://exportify.net" target="_blank" rel="noopener noreferrer"><Sign n="link" /><span><b>{t('Datei aus Spotify holen')}</b><small>exportify.net</small></span><Sign n="external" /></a>
    {:else}
      <form id="{uid}-f" onsubmit={make}>
        {#if got.lists.length > 1}<PickRow title={t('Playlist')} value={got.list} list={got.lists.map((l, i) => [i, l.name])} change={(i) => void work(() => look(i))} />{/if}
        {#if got.before}<PickRow title={t('Ziel')} value={into} list={[['before', t('„{name}“ ergänzen', { name: got.before.name })], ['new', t('Neue Playlist')]]} change={(v) => (into = v)} />{/if}
        {#if !adding}<Lab name={t('Name')}><Field label={t('Name')} maxlength={200} required autocomplete="off" bind:value={name} /></Lab>{/if}
      </form>
      <div class="s-srow"><span><b>{adding ? t('Neu auf deinem Server') : t('Auf deinem Server')}</b></span><span class="s-val">{count.found}</span></div>
      <div class="s-srow"><span><b>{t('Fehlen')}</b></span><span class="s-val">{count.missing}</span></div>
      {#if unsure.length}
        <h4>{t('Nicht sicher')} · {unsure.length}</h4>
        {#each unsure.slice(0, drawn) as u (u.index)}<Row kind="choice" title={u.title} sub={line(u)} value={chosen(u)} aria-haspopup="menu" aria-expanded="false" onclick={(e) => choose(e.currentTarget, u)} />{/each}
        {#if unsure.length > drawn}<Row title={t('Mehr anzeigen')} onclick={() => (drawn += PART * 5)} />{/if}
      {/if}
    {/if}
  </div>
  {#if problem}<p class="s-say s-err" role="alert">{problem}</p>{/if}
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    {#if got}<button type="submit" form="{uid}-f" aria-busy={busy} disabled={busy || count.found + count.missing === 0}>{adding ? t('Ergänzen') : t('Anlegen')}</button>{/if}
  {/snippet}
</Sheet>

<style>
  .over {
    background: var(--color-overlay-hover);
  }

  h4 {
    margin: 0;
    padding: var(--p-16) var(--p-20) var(--p-4);
    font-size: var(--p-13);
    font-weight: 600;
    color: var(--color-text-tertiary);
  }
</style>
