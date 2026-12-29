<script lang="ts">
  import { onMount } from 'svelte';
  import Sheet from '../parts/Sheet.svelte';
  import Lab from '../parts/Lab.svelte';
  import Field from '../parts/Field.svelte';
  import Area from '../parts/Area.svelte';
  import Row from '../parts/Row.svelte';
  import Btn from '../parts/Btn.svelte';
  import Caps from '../parts/Caps.svelte';
  import Sign from '../parts/Sign.svelte';
  import { openMenu } from '../parts/menu';
  import { toast } from '../parts/toast';
  import Art from './Art.svelte';
  import ChipList from './ChipList.svelte';
  import CastEditor from './CastEditor.svelte';
  import { v1 } from '../api/client';
  import { errorText } from '../api/error-text';
  import { locksAfter, pictureKinds, providerPictures, releaseLabel, searchProblem, searchWords } from '../api/identify';
  import { hasPicture } from '../home-rules';
  import { tmdbOf } from '../issues';
  import type { PictureKind, CastLine, Candidate, ItemEdit, ItemEditState, RemoteImage } from '../api/identify';
  import type { Item } from '../api/types';
  import { t } from '../i18n';

  // What an administrator uses to fix a title: match it again, edit its fields, choose a picture (three sheets), read it again (no
  // sheet, a line at the bottom says so). `changed` runs after a save so the page loads the title again.
  let { mode, item, close, changed }: { mode: 'identify' | 'edit' | 'image' | 'refresh'; item: Item; close: () => void; changed: () => void } = $props();
  const uid = $props.id();
  // The sheet stands for the title it was opened with; the page may load a fresh copy behind it.
  const own = (() => item)();

  let problem = $state('');
  let busy = $state('');
  /** Runs one change: while it runs everything else waits, a failure stands in the sheet. */
  async function run(what: string, call: () => Promise<unknown>, said: string) {
    if (busy) return;
    busy = what;
    problem = '';
    try {
      await call();
      changed();
      close();
      toast(said);
    } catch (err) {
      busy = '';
      problem = errorText(err);
    }
  }

  // ---- Neu zuordnen: looks at once for the title as it is, then for what is typed.
  const music = own.kind === 'album' || own.kind === 'artist';
  let text = $state(own.title);
  let found = $state<'loading' | 'failed' | Candidate[]>('loading');
  let asked = 0;
  let pause: ReturnType<typeof setTimeout> | undefined;
  async function search() {
    clearTimeout(pause);
    const words = searchWords(text);
    if (!words.name) return;
    // The title itself may end in a number: then it is not a year.
    const q = text.trim() === own.title.trim() ? { name: own.title.trim(), ...(own.year ? { year: own.year } : {}) } : words;
    const mine = ++asked;
    problem = '';
    found = 'loading';
    try {
      const r = await v1.identifySearch(own.id, q);
      if (mine === asked) found = r;
    } catch (err) {
      if (mine !== asked) return;
      found = 'failed';
      problem = searchProblem(err, music);
    }
  }
  function typed() {
    clearTimeout(pause);
    pause = setTimeout(() => void search(), 500);
  }
  const isNow = (c: Candidate) => c.id === String(tmdbOf(own.providerIds) ?? '');

  // ---- Bearbeiten
  let f = $state({ title: own.title, sortTitle: own.sortTitle, year: own.year ? String(own.year) : '', age: own.officialRating ?? '', overview: own.overview ?? '', genres: (own.genres ?? []).join(', '), rating: own.communityRating !== undefined ? String(own.communityRating) : '' });
  let loaded = $state<'loading' | 'error' | 'ready'>('loading');
  let orig = $state.raw<ItemEditState>({ genres: [], studios: [], tags: [], people: [], lockedFields: [] });
  let studios = $state<string[]>([]);
  let tags = $state<string[]>([]);
  let cast = $state<CastLine[]>([]);
  let choice = $state<boolean | null>(null);
  let more = $state(false);
  async function loadEdit() {
    loaded = 'loading';
    problem = '';
    try {
      orig = await v1.editState(own.id);
      studios = [...orig.studios];
      tags = [...orig.tags];
      cast = orig.people.map((x, key) => ({ ...x, key }));
      loaded = 'ready';
    } catch (err) {
      loaded = 'error';
      problem = errorText(err);
    }
  }
  const same = (a: string[], b: string[]) => a.length === b.length && a.every((x, i) => x === b[i]);
  const castSame = (a: CastLine[], b: ItemEditState['people']) => a.length === b.length && a.every((x, i) => x.name.trim() === b[i].name && x.kind === b[i].kind && (x.role ?? '').trim() === (b[i].role ?? ''));
  /** The fields that differ from the title, as the server takes them, and their engine names. */
  const draft = $derived.by(() => {
    const edit: ItemEdit = {};
    const wrote: string[] = [];
    const put = <K extends keyof ItemEdit>(k: K, field: string, v: ItemEdit[K]) => ((edit[k] = v), wrote.push(field));
    if (f.title.trim() !== own.title) put('title', 'title', f.title.trim());
    if (f.sortTitle.trim() !== own.sortTitle) put('sortTitle', 'sort_title', f.sortTitle.trim());
    if (f.year.trim() !== (own.year ? String(own.year) : '') && f.year.trim() !== '') put('year', 'year', Number(f.year));
    if (f.age.trim() !== (own.officialRating ?? '')) put('officialRating', 'official_rating', f.age.trim());
    if (f.overview.trim() !== (own.overview ?? '')) put('overview', 'overview', f.overview.trim());
    const genres = f.genres.split(',').map((g) => g.trim()).filter(Boolean);
    if (genres.join(',') !== (own.genres ?? []).join(',')) put('genres', 'genres', genres);
    if (f.rating.trim() !== '' && f.rating.trim() !== String(own.communityRating ?? '')) put('communityRating', 'community_rating', Number(f.rating.replace(',', '.')));
    if (loaded !== 'ready') return { edit, wrote };
    if (!same(studios, orig.studios)) put('studios', 'studios', studios);
    if (!same(tags, orig.tags)) put('tags', 'tags', tags);
    const people = cast.filter((c) => c.name.trim());
    if (!castSame(people, orig.people)) put('people', 'people', people.map((c) => ({ name: c.name.trim(), kind: c.kind, ...((c.role ?? '').trim() ? { role: c.role!.trim() } : {}) })));
    return { edit, wrote };
  });
  const locks = $derived(locksAfter(orig.lockedFields, draft.wrote, choice));
  let first: HTMLInputElement | undefined = $state();

  function save(e: SubmitEvent) {
    e.preventDefault();
    if (busy || loaded !== 'ready') return;
    if (!f.title.trim()) return first?.focus();
    const { edit, wrote } = $state.snapshot(draft);
    if (edit.year !== undefined && !(Number.isInteger(edit.year) && edit.year >= 1800 && edit.year <= 2200)) return void (problem = t('Das Jahr passt nicht.'));
    if (edit.communityRating !== undefined && !(edit.communityRating >= 0 && edit.communityRating <= 10)) return void (problem = t('Die Bewertung geht von 0 bis 10.'));
    if (!wrote.length && same([...locks].sort(), [...orig.lockedFields].sort())) return close();
    const lockedFields = [...locks];
    void run('save', async () => {
      await v1.editItem(own.id, { ...edit, lockedFields });
      // The server locks every field this call writes. A field that stays open is opened by a second call.
      if (wrote.some((k) => !lockedFields.includes(k))) await v1.editItem(own.id, { lockedFields });
    }, t('Gesichert'));
  }

  // ---- Bild wählen
  let kind = $state<PictureKind>('primary');
  let pics = $state<'loading' | 'failed' | RemoteImage[]>('loading');
  let has = $state<Record<string, boolean>>(Object.fromEntries(pictureKinds(own.kind).map((k) => [k, hasPicture(own.images, k)])));
  async function loadPics(k: PictureKind) {
    kind = k;
    problem = '';
    // Ready-made pictures exist for poster, backdrop and logo of films and series; every type takes an own file.
    if (!providerPictures(own.kind, k)) return void (pics = []);
    pics = 'loading';
    try {
      const l = await v1.remoteImages(own.id, k as RemoteImage['kind']);
      if (k === kind) pics = l;
    } catch (err) {
      if (k !== kind) return;
      pics = 'failed';
      problem = errorText(err);
    }
  }
  let file: HTMLInputElement | undefined = $state();
  function upload() {
    const chosen = file?.files?.[0];
    if (chosen) void run('upload', () => v1.uploadImage(own.id, kind, chosen), t('Bild gesichert'));
  }
  async function remove() {
    if (busy) return;
    busy = 'remove';
    problem = '';
    try {
      await v1.deleteImage(own.id, kind);
      has[kind] = false;
      changed();
    } catch (err) {
      problem = errorText(err);
    }
    busy = '';
  }
  const names: Record<PictureKind, () => string> = { primary: () => t('Poster'), backdrop: () => t('Hintergrund'), logo: () => t('Logo'), banner: () => t('Banner'), thumb: () => t('Vorschaubild'), disc: () => t('Disc') };

  // ---- Metadaten aktualisieren
  async function refresh() {
    close();
    toast(t('Metadaten werden aktualisiert'), 'reload');
    try {
      await v1.refreshItem(own.id, false);
      changed();
    } catch (err) {
      toast(errorText(err), 'warn');
    }
  }
  onMount(() => {
    if (mode === 'identify') void search();
    else if (mode === 'edit') void loadEdit();
    else if (mode === 'image') void loadPics('primary');
    else void refresh();
    return () => clearTimeout(pause);
  });
</script>

{#snippet cancel()}<button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>{/snippet}
{#snippet trouble()}{#if problem}<p class="s-say s-err" role="alert">{problem}</p>{/if}{/snippet}

{#if mode === 'identify'}
  <Sheet title={music ? t('Identifizieren') : t('Neu zuordnen')} {close} end={cancel}>
    <form class="s-lab" role="search" onsubmit={(e) => (e.preventDefault(), void search())}>
      <Field n="mag" label={t('Titel suchen')} type="search" enterkeyhint="search" maxlength={200} autocomplete="off" bind:value={text} oninput={typed} />
    </form>
    {#if found === 'loading'}
      <div aria-busy="true">{#each [0, 1, 2] as n (n)}<div class="s-srow"><span class="mini s-c s-sk"></span><span><span class="s-sk s-c line"></span></span></div>{/each}</div>
    {:else if found !== 'failed'}
      {#each found as c (c.id)}
        {@const sub = [c.year, c.kind && releaseLabel(c.kind), isNow(c) && t('Jetzt')].filter(Boolean).join(' · ')}
        <button type="button" class="s-srow" title={c.overview} aria-busy={busy === c.id} disabled={busy !== '' && busy !== c.id} onclick={() => run(c.id, () => v1.identifyApply(own.id, c.id), t('Neu zugeordnet'))}>
          <span class="mini pic s-c">{#if isNow(c)}<Art id={own.id} kind="primary" width={96} rev={own.rev} has={hasPicture(own.images, 'primary')} />{/if}</span>
          <span class="tx"><b>{c.title}</b>{#if sub}<small>{sub}</small>{/if}</span>
        </button>
      {:else}
        <p class="s-say" role="status">{t('Keine Treffer. Versuch einen anderen Titel.')}</p>
      {/each}
    {/if}
    {@render trouble()}
  </Sheet>
{:else if mode === 'edit'}
  <Sheet title={t('Bearbeiten')} {close}>
    <form id="{uid}-f" onsubmit={save}>
      <Lab name={t('Titel')}><Field label={t('Titel')} maxlength={300} autocomplete="off" bind:el={first} bind:value={f.title} /></Lab>
      <div class="two">
        <Lab name={t('Jahr')}><Field label={t('Jahr')} inputmode="numeric" maxlength={4} autocomplete="off" bind:value={f.year} /></Lab>
        <Lab name={t('Altersfreigabe')}><Field label={t('Altersfreigabe')} maxlength={32} autocomplete="off" bind:value={f.age} /></Lab>
      </div>
      <Lab name={t('Genres')}><Field label={t('Genres')} autocomplete="off" bind:value={f.genres} /></Lab>
      <Lab name={t('Beschreibung')}><Area label={t('Beschreibung')} maxlength={20000} bind:value={f.overview} /></Lab>
      <Row title={t('Weitere Angaben')} aria-expanded={more} onclick={() => (more = !more)}>{#snippet tail()}<Sign n={more ? 'up' : 'down'} s={13} />{/snippet}</Row>
      {#if more}
        <div class="rest">
          <div class="two">
            <Lab name={t('Sortiertitel')}><Field label={t('Sortiertitel')} maxlength={300} autocomplete="off" bind:value={f.sortTitle} /></Lab>
            <Lab name={t('Bewertung')}><Field label={t('Bewertung')} inputmode="decimal" maxlength={4} autocomplete="off" bind:value={f.rating} /></Lab>
          </div>
          {#if loaded === 'ready'}
            <Lab name={t('Studios')}><ChipList items={studios} label={t('Studios')} addLabel={t('Studio hinzufügen')} change={(n) => (studios = n)} /></Lab>
            <Lab name={t('Tags')}><ChipList items={tags} label={t('Tags')} addLabel={t('Tag hinzufügen')} change={(n) => (tags = n)} /></Lab>
            <Lab name={t('Besetzung')}><CastEditor lines={cast} change={(n) => (cast = n)} /></Lab>
          {:else if loaded === 'loading'}
            <div class="s-lab" aria-busy="true"><span class="s-sk s-c line"></span></div>
          {/if}
        </div>
      {/if}
      <Row kind="switch" title={t('Vor dem Aktualisieren schützen')} on={locks.length > 0} disabled={loaded !== 'ready' || busy !== ''} onclick={() => (choice = locks.length === 0)} />
      {@render trouble()}
      {#if loaded === 'error'}<div class="again"><Btn kind="word" n="reload" onclick={loadEdit}>{t('Nochmal versuchen')}</Btn></div>{/if}
    </form>
    {#snippet end()}
      {@render cancel()}
      <button type="submit" form="{uid}-f" aria-busy={busy === 'save'} disabled={busy !== '' || loaded !== 'ready'}>{t('Sichern')}</button>
    {/snippet}
  </Sheet>
{:else if mode === 'image'}
  <Sheet title={t('Bild wählen')} {close} end={cancel}>
    <div class="s-lab"><Caps label={t('Bild wählen')} list={pictureKinds(own.kind).map((k) => [k, names[k]()])} value={kind} change={(k) => void loadPics(k)} /></div>
    <div class="grid" class:wide={kind !== 'primary'} class:whole={kind === 'logo'} aria-busy={pics === 'loading'}>
      {#if has[kind]}
        {#key kind + item.rev}
          <button type="button" class="pic s-c s-press" aria-label={t('Jetziges Bild')} aria-haspopup="menu" aria-busy={busy === 'remove'} disabled={busy !== ''} onclick={(e) => openMenu(e.currentTarget, { title: names[kind](), rows: [{ n: 'trash', label: t('Bild entfernen'), warn: true, pick: () => void remove() }] })}>
            <Art id={own.id} {kind} width={320} rev={item.rev} eager /><span class="s-badge s-c"><Sign n="tick" /></span>
          </button>
        {/key}
      {/if}
      {#if pics === 'loading'}
        {#each [0, 1, 2] as n (n)}<span class="pic s-c s-sk"></span>{/each}
      {:else if pics !== 'failed'}
        {#each pics as p, i (p.url)}
          <button type="button" class="pic s-c s-press" title={p.language?.toUpperCase()} aria-busy={busy === p.url} disabled={busy !== '' && busy !== p.url} aria-label={t('Bild {n}', { n: i + 1 })} onclick={() => run(p.url, () => v1.setRemoteImage(own.id, p.kind, p.url), t('Bild gesichert'))}>
            <img class="loaded" src={p.thumbUrl} crossorigin="anonymous" alt="" loading="lazy" decoding="async" onerror={(e) => e.currentTarget.remove()} />
          </button>
        {/each}
      {/if}
      <button type="button" class="pic up s-c s-press" aria-busy={busy === 'upload'} disabled={busy !== ''} onclick={() => file?.click()}><Sign n="plus" /><span>{t('Hochladen')}</span></button>
    </div>
    <input hidden type="file" accept="image/jpeg,image/png,image/gif,image/webp" bind:this={file} onchange={upload} />
    {@render trouble()}
    {#if pics === 'failed'}<div class="again"><Btn kind="word" n="reload" onclick={() => loadPics(kind)}>{t('Nochmal versuchen')}</Btn></div>{/if}
  </Sheet>
{/if}

<style>
  .mini {
    --r: var(--r-s);

    flex: none !important;
    width: var(--p-36);
    height: var(--p-54);
    aspect-ratio: auto;
    background: var(--color-surface-raised);
  }

  .tx {
    flex: 1;
    overflow-wrap: anywhere;
  }

  .line {
    width: 60%;
    height: var(--p-12);
  }

  .two {
    display: grid;
    grid-template-columns: 1fr 1fr;
  }

  .two > :global(.s-lab + .s-lab) {
    margin-left: calc(-1 * var(--p-8));
  }

  .rest {
    padding-top: var(--p-8);
  }

  .again {
    padding: 0 var(--p-8) var(--p-8);
  }

  .grid {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--p-12);
    padding: 0 var(--p-20) var(--p-20);
  }

  .grid.wide {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .grid.wide > * {
    aspect-ratio: 16 / 9;
  }

  .whole > .pic > :global(img) {
    object-fit: contain;
  }

  .grid > :disabled:not([aria-busy='true']) {
    opacity: 0.5;
  }

  .up {
    display: grid;
    place-items: center;
    align-content: center;
    gap: var(--p-8);
    background: var(--color-surface-raised);
    font-size: var(--p-13);
    line-height: var(--p-16);
    color: var(--color-text-secondary);
  }
</style>
