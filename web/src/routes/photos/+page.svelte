<script lang="ts">
  import { untrack } from 'svelte';
  import Icon from '#lib/ui/Icon.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import PhotoViewer from '#lib/ui/PhotoViewer.svelte';
  import { page } from '$app/state';
  import { resolve } from '$app/paths';
  import { v1, ApiError, imageUrl } from '#lib/api/client';
  import type { Item, Library } from '#lib/api/types';
  import { settle, loading, recall, remember, keepShown, type Load } from '#lib/state/load';
  import { groupByMonth, justify, rowsHeight, ratioOf } from '#lib/photos-rules';
  import { queryParam, count, duration } from '#lib/format';
  import { t, lang } from '#lib/i18n';

  // Photos and home videos: every photo by month in justified rows, or the folders (albums) of the disk. Tap opens the viewer.
  type Data = { items: Item[]; total: number; next: string | undefined; tail: 'idle' | 'loading' | 'offline' | 'failed' };
  const GAP = 4;
  const album = $derived(queryParam(page.url, 'album'));
  const mode = $derived(queryParam(page.url, 'view') === 'albums' || album ? 'albums' : 'all');
  const key = $derived(`photos:${mode}:${album}`);
  let view = $state<Load<Data>>(loading);
  let libs = $state<Library[]>([]);
  let gridW = $state(0);
  let sentinel: HTMLElement | undefined = $state();
  let opened = $state<number | null>(null);
  let denied = $state(false);
  const locale = lang === 'de' ? 'de-DE' : 'en-GB';
  const monthName = (ms: number) => new Intl.DateTimeFormat(locale, { month: 'long', year: 'numeric', timeZone: 'UTC' }).format(ms);

  async function fetchPage(cursor?: string) {
    if (mode === 'all') return v1.items({ kind: 'photo,video', recursive: true, limit: 400, cursor });
    // Folders: the albums, photos and clips directly in the album, or in the root of each photo library.
    if (album) return v1.items({ parentId: album, kind: 'photo_album,photo,video', limit: 400, cursor });
    const roots = libs.length ? libs : await v1.libraries().then((l) => (libs = l.filter((x) => x.kind === 'photos')));
    const pages = await Promise.all(roots.map((l) => v1.items({ parentId: l.id, kind: 'photo_album,photo,video', limit: 400 })));
    return { items: pages.flatMap((p) => p.items), total: pages.reduce((n, p) => n + p.total, 0), nextCursor: undefined };
  }
  async function load() {
    const k = key;
    denied = false;
    view = recall<Data>(k) ?? loading;
    const r = await settle(() => fetchPage(), (p) => p.items.length === 0);
    if (k !== key) return;
    if (r.kind === 'error' && r.message === t('Das darfst du nicht.')) denied = true;
    const next: Load<Data> = r.kind === 'ready' ? { kind: 'ready', data: { items: r.data.items, total: r.data.total, next: r.data.nextCursor, tail: 'idle' } } : r;
    remember(k, next);
    view = keepShown(view, next);
  }
  async function more() {
    if (view.kind !== 'ready' || !view.data.next || view.data.tail === 'loading') return;
    const d = view.data;
    const k = key;
    view = { kind: 'ready', data: { ...d, tail: 'loading' } };
    try {
      const p = await fetchPage(d.next);
      if (k !== key) return;
      view = { kind: 'ready', data: { items: [...d.items, ...p.items], total: p.total, next: p.nextCursor, tail: 'idle' } };
    } catch (e) {
      view = { kind: 'ready', data: { ...d, tail: e instanceof ApiError && e.kind === 'offline' ? 'offline' : 'failed' } };
    }
  }
  $effect(() => {
    key;
    opened = null;
    // load() reads `libs` and writes it after its fetch; tracked, that write would load the page a second time
    untrack(() => void load());
  });
  const pieces = $derived(view.kind === 'ready' ? view.data.items.length : 0);
  $effect(() => {
    // A new watcher for every page: one that stays misses an end that goes and comes back while the browser is busy.
    void pieces;
    if (!sentinel) return;
    const io = new IntersectionObserver((es) => es.some((e) => e.isIntersecting) && void more(), { rootMargin: '800px' });
    io.observe(sentinel);
    return () => io.disconnect();
  });

  const target = $derived(gridW < 600 ? 112 : gridW < 1000 ? 170 : 220);
  const folders = (d: Data) => d.items.filter((i) => i.kind === 'photo_album');
  const media = (d: Data) => d.items.filter((i) => i.kind !== 'photo_album');
  const months = (d: Data) => groupByMonth(media(d)).map((m) => ({ ...m, rows: justify(m.items, gridW, target, GAP) }));
  // The viewer walks the photos in the order they are shown.
  const flat = (d: Data) => groupByMonth(media(d)).flatMap((m) => m.items);
  const HEAD = 52;
  const album$ = $derived(view.kind === 'ready' ? view.data.items.find((i) => i.id === album) : undefined);
  const albumTitle = $derived(album$?.title ?? '');
  const total = $derived(view.kind === 'ready' ? view.data.total : 0);
  const open = (d: Data, id: string) => (opened = flat(d).findIndex((i) => i.id === id));
  const here = $derived(`${resolve('/photos')}`);
</script>

<svelte:head><title>{t('Fotos')} · Swiftly</title></svelte:head>

<div class="content pad-top" style="gap: 0">
  <div class="libhead">
    <h1 class="libtitle">{album ? albumTitle || t('Ordner') : t('Fotos')}</h1>
    {#if view.kind === 'ready'}<span class="libcount">{total === 1 ? t('1 Foto') : t('{n} Fotos', { n: count(total) })}</span>{/if}
  </div>
  <div class="seg" role="group" aria-label={t('Ansicht der Fotos')}>
    <a class="segb" class:on={mode === 'all'} aria-current={mode === 'all' ? 'page' : undefined} href={here}>{t('Alle Fotos')}</a>
    <a class="segb" class:on={mode === 'albums'} aria-current={mode === 'albums' ? 'page' : undefined} href="{here}?view=albums">{t('Alben')}</a>
  </div>
  {#if album}<a class="crumb" href="{here}?view=albums"><Icon lucide="chevron-left" role="inline" />{t('Zurück zu den Alben')}</a>{/if}

  {#if view.kind === 'ready'}
    {@const d = view.data}
    {#if d.tail === 'offline'}
      <div class="banner" role="status"><Icon name="wifi-slash" role="menu" />{t('Keine Verbindung. Versuch es gleich noch mal.')}</div>
    {/if}
    {#if folders(d).length}
      <div class="albums">
        {#each folders(d) as f (f.id)}
          <a class="album" href="{here}?album={f.id}" aria-label={t('Album öffnen: {title}', { title: f.title })}>
            <span class="cover"><Icon lucide="folder" role="hero" /><img src={imageUrl(f.id, 'primary', 360)} alt="" loading="lazy" decoding="async" onerror={(e) => ((e.currentTarget as HTMLElement).style.display = 'none')} /></span>
            <b>{f.title}</b>
          </a>
        {/each}
      </div>
    {/if}
    <div class="grid" bind:clientWidth={gridW}>
      {#if gridW > 0}
        {#each months(d) as m (m.key)}
          <section class="month" style:contain-intrinsic-size="auto {HEAD + rowsHeight(m.rows, GAP)}px">
            <h2>{monthName(m.at)}</h2>
            {#each m.rows as r, n (n)}
              <div class="row" style:height="{r.h}px">
                {#each r.cells as c (c.item.id)}
                  <button class="cell" style:width="{c.w}px" style:background-color={c.item.image?.color} aria-label={c.item.kind === 'video' ? t('Video abspielen: {title}', { title: c.item.title }) : t('Foto öffnen: {title}', { title: c.item.title })} onclick={() => open(d, c.item.id)}>
                    <img src={imageUrl(c.item.id, 'primary', 360, c.item.image?.tag)} alt="" loading="lazy" decoding="async" width={Math.round(c.w)} height={Math.round(r.h)} onload={(e) => (e.currentTarget as HTMLElement).classList.add('loaded')} onerror={(e) => ((e.currentTarget as HTMLElement).style.visibility = 'hidden')} />
                    {#if c.item.kind === 'video'}<span class="clip"><Icon lucide="play" role="inline" />{c.item.runtimeMs ? duration(c.item.runtimeMs) : ''}</span>{/if}
                  </button>
                {/each}
              </div>
            {/each}
          </section>
        {/each}
      {/if}
    </div>
    {#if media(d).length === 0 && folders(d).length === 0}<p class="meta" style="margin-top: var(--space-6)">{t('Dieser Ordner ist leer.')}</p>{/if}
    {#if d.next}
      <div bind:this={sentinel} style="height: 1px"></div>
      {#if d.tail === 'offline' || d.tail === 'failed'}<button class="morelink" onclick={more}>{t('Nochmal versuchen')}</button>{/if}
    {/if}
    {#if opened !== null && opened >= 0}
      <PhotoViewer items={flat(d)} start={opened} onclose={() => (opened = null)} />
    {/if}
  {:else if denied}
    <div class="state" role="alert">
      <Icon lucide="lock" role="hero" />
      <h1>{t('Keine Berechtigung')}</h1>
      <p>{t('Für dein Konto ist hier nichts freigegeben. Frag den Administrator des Servers.')}</p>
    </div>
  {:else}
    <StateView state={view} retry={load}>
      {#snippet skeleton()}
        <div class="grid" bind:clientWidth={gridW}>
          <div class="skh sk"></div>
          {#each [0.18, 0.12] as h, n (n)}
            <div class="row" style:height="{Math.round(h * 900)}px">
              {#each [1.5, 0.75, 1.5, 1, 1.5] as r, m (m)}<div class="sk cell" style:flex="{r} 1 0"></div>{/each}
            </div>
          {/each}
        </div>
      {/snippet}
      {#snippet empty()}
        <div class="state">
          <Icon lucide="images" role="hero" />
          <h1>{t('Noch keine Fotos')}</h1>
          <p>{t('Zeig Swiftly den Ordner mit deinen Fotos und Heimvideos. Es sortiert sie nach Monat und Ordner.')}</p>
          <button class="prim" onclick={load}>{t('Aktualisieren')}</button>
        </div>
      {/snippet}
    </StateView>
  {/if}
</div>

<style>
  .seg {
    display: inline-flex;
    gap: var(--space-hair);
    padding: var(--space-hair);
    margin-top: var(--space-3);
    border-radius: var(--radius-control);
    background: var(--color-surface-control);
    width: fit-content;
  }

  .segb {
    padding: var(--space-snug) var(--space-tight-mid);
    border-radius: var(--radius-field);
    font-size: 13px;
    font-weight: 500;
    color: var(--color-text-secondary);
    transition: background-color 120ms ease-out;
  }

  .segb.on {
    background: var(--color-surface-raised);
    color: var(--color-text-primary);
  }

  .crumb {
    display: inline-flex;
    align-items: center;
    gap: var(--space-1);
    margin-top: var(--space-3);
    color: var(--color-text-secondary);
    font-size: 14px;
  }

  .albums {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(140px, 1fr));
    gap: var(--space-4);
    margin-top: var(--space-5);
  }

  .album {
    display: grid;
    gap: var(--space-2);
    min-width: 0;
  }

  .cover {
    position: relative;
    display: grid;
    place-items: center;
    aspect-ratio: 4 / 3;
    border-radius: var(--radius-small);
    background: var(--color-surface-group);
    color: var(--color-text-tertiary);
    overflow: hidden;
  }

  .cover img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }

  .album b {
    font-size: 14px;
    font-weight: 500;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .grid {
    margin-top: var(--space-4);
    width: 100%;
  }

  .month {
    content-visibility: auto;
    contain-intrinsic-size: auto 400px;
    padding-bottom: var(--space-4);
  }

  .month h2 {
    height: 36px;
    margin: 0;
    padding-top: var(--space-2);
    font-size: 17px;
    font-weight: 600;
    line-height: 28px;
    text-transform: capitalize;
  }

  .row {
    display: flex;
    gap: var(--space-1);
    margin-bottom: var(--space-1);
  }

  .cell {
    position: relative;
    flex: none;
    padding: 0;
    border: 0;
    border-radius: var(--radius-key);
    overflow: hidden;
    background-color: var(--color-surface-group);
    cursor: pointer;
    transition: transform 120ms ease-out;
  }

  .cell:active {
    transform: scale(0.98);
  }

  .cell img {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: cover;
    opacity: 0;
    transition: opacity 180ms ease-out;
  }

  .cell img:global(.loaded) {
    opacity: 1;
  }

  .clip {
    position: absolute;
    left: 6px;
    bottom: 6px;
    display: inline-flex;
    align-items: center;
    gap: var(--space-tight);
    padding: var(--space-hair) var(--space-snug);
    border-radius: var(--radius-key);
    font-size: 12px;
    font-variant-numeric: tabular-nums;
    color: var(--color-text-primary);
    background: color-mix(in srgb, var(--color-surface-base) 70%, transparent);
  }

  .skh {
    height: 28px;
    width: 140px;
    margin: var(--space-2) 0 var(--space-2);
  }

  .sk.cell {
    border-radius: var(--radius-key);
  }
</style>
