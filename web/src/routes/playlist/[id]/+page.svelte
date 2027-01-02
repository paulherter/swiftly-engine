<script lang="ts">
  import { page } from '$app/state';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { tick, untrack } from 'svelte';
  import { ask } from '#lib/parts/ask';
  import Btn from '#lib/parts/Btn.svelte';
  import { hold } from '#lib/parts/hold';
  import { openMenu } from '#lib/parts/menu';
  import type { MenuRow } from '#lib/parts/Menu.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';
  import { toast } from '#lib/parts/toast';
  import Art from '#lib/ui/Art.svelte';
  import NameSheet from '#lib/ui/NameSheet.svelte';
  import More from '#lib/ui/music/More.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import TitlePage from '#lib/title/TitlePage.svelte';
  import { plain, stands } from '#lib/state/ground.svelte';
  import { ApiError, v1 } from '#lib/api/client';
  import type { Playlist, PlaylistRow } from '#lib/api/playlists';
  import { seriesOf } from '#lib/api/series';
  import { tileHref, type SeriesRef } from '#lib/home-rules';
  import { playlistLine, rowLine, titleCount, wideOf } from '#lib/list-rules';
  import { PLAYLIST_PART, playlistPage, type PlaylistPage as Data } from '#lib/pages';
  import { Visit } from '#lib/state/visit.svelte';
  import { t } from '#lib/i18n';
  import { edgeScroll, moved, slotAt, slotWhile } from '#lib/reorder-rules';

  const visit = new Visit(playlistPage, () => page.params.id ?? '');
  const view = $derived(visit.view);
  // Until the title is there the colour one comes from stays; then the page of the title says its own.
  stands(() => (view.kind === 'loading' || view.kind === 'ready' ? undefined : plain));
  let naming = $state(false);
  // An episode names its series; the names come after the rows.
  let series = $state<Record<string, SeriesRef>>({});
  const id = $derived(visit.id);
  let list: HTMLElement | undefined = $state();


  // Asked again only for other titles, not for another order of the same ones.
  const titles = $derived(view.kind === 'ready' ? view.data.rows.map((x) => x.item.id).sort().join() : '');
  $effect(() => {
    const i = titles && visit.id;
    const l = untrack(() => (view.kind === 'ready' ? view.data.rows : []));
    if (i) void seriesOf(l.map((x) => x.item)).then((r) => i === visit.id && (series = r), () => {});
  });

  const gone = (e: unknown) => e instanceof ApiError && e.kind === 'server' && e.code === 'not_found';
  const failed = (e: unknown) => toast(e instanceof ApiError && e.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : t('Das hat nicht geklappt'), 'warn');

  // Rows move by transform only: remember where each one is, change the list, then slide every row from its old place.
  const cellsOf = () => [...(list?.querySelectorAll<HTMLElement>('[data-entry]') ?? [])];
  const places = () => new Map(cellsOf().map((el) => [el.dataset.entry ?? '', el.getBoundingClientRect()]));
  async function glide(before: Map<string, DOMRect>) {
    await tick();
    if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    for (const el of cellsOf()) {
      const was = before.get(el.dataset.entry ?? '');
      if (!was) continue;
      const now = el.getBoundingClientRect();
      const dx = was.left - now.left;
      const dy = was.top - now.top;
      if (dx || dy) el.animate([{ transform: `translate(${dx}px, ${dy}px)` }, { transform: 'none' }], { duration: 240, easing: 'cubic-bezier(0.23, 1, 0.32, 1)' });
    }
  }

  let growing = false;
  /** The next part, once the end of the list is near. */
  async function more() {
    const was = view.kind === 'ready' ? view.data : undefined;
    if (growing || !was?.next) return;
    growing = true;
    const of = id;
    try {
      const p = await v1.playlist(of, { limit: PLAYLIST_PART, cursor: was.next });
      const now = of === visit.id && visit.view.kind === 'ready' ? visit.view.data : undefined;
      // Moved or taken out in the meantime: the end of the list asks again.
      if (now?.next !== was.next) return;
      const have = new Set(now?.rows.map((r) => r.entryId));
      visit.put({ playlist: p.playlist, rows: [...(now?.rows ?? []), ...p.items.filter((r) => !have.has(r.entryId))], ...(p.nextCursor ? { next: p.nextCursor } : {}) });
    } catch {
      // The next look at the end of the list tries again.
    } finally {
      growing = false;
    }
  }

  async function change(data: Data, rows: PlaylistRow[], call: () => Promise<unknown>, before: Map<string, DOMRect> = places()) {
    visit.put({ ...data, rows });
    void glide(before);
    try {
      await call();
    } catch (e) {
      if (gone(e)) {
        visit.view = { kind: 'error', message: t('Die Liste gibt es nicht mehr.') };
        return;
      }
      // The server did not take it: show what the server has and say so.
      await visit.load();
      failed(e);
    }
  }
  function move(data: Data, from: number, to: number) {
    if (to < 0 || to >= data.rows.length) return;
    void change(data, moved(data.rows, from, to), () => v1.moveEntry(id, data.rows[from].entryId, to));
  }
  function drop(data: Data, at: number) {
    // The part behind begins one place earlier then.
    const next = data.next && { next: `o${Number(data.next.slice(1)) - 1}` };
    void change(
      { ...data, ...next },
      data.rows.filter((_, n) => n !== at),
      () => v1.removeFromPlaylist(id, [data.rows[at].entryId])
    );
  }
  // Alt and an arrow move the row the cursor is in; the cursor goes with it.
  function keys(e: KeyboardEvent, data: Data, n: number) {
    if (data.playlist.auto || !e.altKey || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) return;
    e.preventDefault();
    const el = e.target as HTMLElement;
    move(data, n, n + (e.key === 'ArrowUp' ? -1 : 1));
    void tick().then(() => (el.focus({ preventScroll: true }), el.scrollIntoView({ block: 'nearest' })));
  }

  // Drag to reorder: the mouse takes a row anywhere, a finger at its dots (elsewhere it scrolls). A few pixels decide between
  // a press and a pull.
  let drag = $state<{ from: number; to: number } | null>(null);
  let pulled = 0;
  const justPulled = () => Date.now() - pulled < 300;
  // The click that ends a pull opens nothing.
  const afterPull = (e: MouseEvent) => {
    if (!justPulled()) return;
    e.preventDefault();
    e.stopPropagation();
  };
  function press(e: PointerEvent, data: Data, from: number) {
    if (data.playlist.auto || e.button !== 0 || drag || (e.pointerType !== 'mouse' && !(e.target as Element).closest('[data-pull]'))) return;
    const row = e.currentTarget as HTMLElement;
    const off = () => {
      window.removeEventListener('pointermove', look);
      window.removeEventListener('pointerup', off);
      window.removeEventListener('pointercancel', off);
    };
    const look = (ev: PointerEvent) => {
      if (ev.pointerId !== e.pointerId || Math.hypot(ev.clientX - e.clientX, ev.clientY - e.clientY) < 6) return;
      off();
      pull(row, ev, { x: e.clientX, y: e.clientY }, data, from);
    };
    window.addEventListener('pointermove', look);
    window.addEventListener('pointerup', off);
    window.addEventListener('pointercancel', off);
  }
  // The held row follows the pointer 1:1 (transform only), the others slide aside to make room, the page scrolls at its edges.
  // On release the row settles into the slot it hovers over.
  function pull(handle: HTMLElement, e: PointerEvent, at: { x: number; y: number }, data: Data, from: number) {
    const cells = cellsOf();
    const cell = cells[from];
    if (!cell) return;
    handle.setPointerCapture(e.pointerId);
    // Boxes in page coordinates, so scrolling while holding does not break the hit test.
    const boxes = cells.map((c) => {
      const r = c.getBoundingClientRect();
      return { left: r.left + scrollX, top: r.top + scrollY, width: r.width, height: r.height };
    });
    const sx = at.x + scrollX;
    const sy = at.y + scrollY;
    const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
    let px = e.clientX;
    let py = e.clientY;
    let to = from;
    let raf = 0;
    drag = { from, to };
    const place = () => {
      cell.style.transform = `translate(${px + scrollX - sx}px, ${py + scrollY - sy}px)`;
      const next = slotAt(boxes, px + scrollX, py + scrollY);
      if (next < 0 || next === to) return;
      to = next;
      drag = { from, to };
      cells.forEach((c, i) => {
        if (i === from) return;
        const slot = slotWhile(i, from, to);
        c.style.transition = calm ? '' : 'transform 200ms cubic-bezier(0.23, 1, 0.32, 1)';
        c.style.transform = slot === i ? '' : `translate(${boxes[slot].left - boxes[i].left}px, ${boxes[slot].top - boxes[i].top}px)`;
      });
    };
    const scroll = () => {
      const step = edgeScroll(py, innerHeight);
      if (step) {
        scrollBy(0, step);
        place();
      }
      raf = requestAnimationFrame(scroll);
    };
    raf = requestAnimationFrame(scroll);
    const onMove = (ev: PointerEvent) => {
      px = ev.clientX;
      py = ev.clientY;
      place();
    };
    const end = (commit: boolean) => {
      handle.removeEventListener('pointermove', onMove);
      handle.removeEventListener('pointerup', onUp);
      handle.removeEventListener('pointercancel', onCancel);
      cancelAnimationFrame(raf);
      pulled = Date.now();
      const target = commit ? to : from;
      drag = null;
      const before = places();
      cells.forEach((c) => {
        c.style.transition = '';
        c.style.transform = '';
      });
      if (target === from) return void glide(before);
      void change(data, moved(data.rows, from, target), () => v1.moveEntry(id, data.rows[from].entryId, target), before);
    };
    const onUp = () => end(true);
    const onCancel = () => end(false);
    handle.addEventListener('pointermove', onMove);
    handle.addEventListener('pointerup', onUp);
    handle.addEventListener('pointercancel', onCancel);
    place();
  }

  async function rename(name: string) {
    const p = await v1.renamePlaylist(id, name);
    if (view.kind === 'ready') visit.put({ ...view.data, playlist: p });
  }
  async function remove(name: string) {
    if (!(await ask(t('„{name}“ löschen?', { name }), t('Löschen'), { text: t('Die Filme bleiben auf dem Server.') }))) return;
    try {
      await v1.deletePlaylist(id);
    } catch (e) {
      if (!gone(e)) return void failed(e);
    }
    await goto(resolve('/playlists'), { replace: true });
    void toast(t('Wiedergabeliste gelöscht'));
  }

  const playHref = (itemId: string) => `${resolve('/play/[id]', { id: itemId })}?list=${id}&start=0`;
  // eslint-disable-next-line svelte/no-navigation-without-resolve
  const mix = (rows: PlaylistRow[]) => void goto(playHref(rows[Math.floor(Math.random() * rows.length)].item.id));
  const listMenu = (b: HTMLElement, name: string) =>
    openMenu(b, {
      title: name,
      rows: [
        { n: 'pencil', label: t('Umbenennen'), pick: () => (naming = true) },
        { n: 'trash', label: t('Löschen'), warn: true, pick: () => void remove(name) }
      ]
    });
  function rowMenu(b: HTMLElement, data: Data, n: number) {
    if (data.playlist.auto || drag || justPulled()) return;
    const rows: (MenuRow | false)[] = [
      n > 0 && { n: 'up', label: t('Nach oben'), pick: () => move(data, n, n - 1) },
      n < data.rows.length - 1 && { n: 'down', label: t('Nach unten'), pick: () => move(data, n, n + 1) },
      { n: 'minus', label: t('Aus der Liste'), pick: () => drop(data, n) }
    ];
    openMenu(b, { title: data.rows[n].item.title, rows: rows.filter((r): r is MenuRow => !!r) });
  }
  const itemHref = (r: PlaylistRow) => tileHref(r.item, { play: (i) => resolve('/play/[id]', { id: i }), item: (i) => resolve('/item/[id]', { id: i }) }, series[r.item.id]);
  const title = $derived(view.kind === 'ready' ? view.data.playlist.name : '');
</script>

<svelte:head><title>{title ? `${title} · ` : ''}Swiftly</title></svelte:head>

{#if view.kind === 'ready'}
  {@const data = view.data}
  {@const first = data.rows[0]}
  {@const items = data.rows.map((r) => r.item)}
  <TitlePage name={title} meta={data.next ? titleCount(data.playlist.itemCount) : playlistLine(items)} picture={wideOf(items.map((i) => series[i.id] ?? i))} tint={first ? null : 220}>
    {#snippet act()}
      {#if first}<Btn full n="play" href={playHref(first.item.id)}>{t('Abspielen')}</Btn>{/if}
      <div class="s-cols">
        {#if first}<button type="button" class="s-col-btn s-press" onclick={() => mix(data.rows)}><Sign n="shuffle" /><span>{t('Zufällig')}</span></button>{/if}
        <button type="button" class="s-col-btn s-press" aria-haspopup="menu" onclick={(e) => listMenu(e.currentTarget, title)}><Sign n="dots" /><span>{t('Mehr')}</span></button>
      </div>
    {/snippet}
    {#if first}
      <ul class="s-lrows" bind:this={list}>
        {#each data.rows as r, n (r.entryId)}
          {@const ref = series[r.item.id]}
          {@const pic = ref ?? r.item}
          <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
          <li class="s-lrow s-c" class:lift={drag?.from === n} data-entry={r.entryId} use:hold={(el) => rowMenu(el, data, n)} onpointerdown={(e) => press(e, data, n)} onclickcapture={afterPull} onkeydown={(e) => keys(e, data, n)}>
            <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
            <a href={itemHref(r)} draggable="false" aria-keyshortcuts={data.playlist.auto ? undefined : 'Alt+ArrowUp Alt+ArrowDown'}>
              <span class="mini s-c"><Art id={pic.id} kind="primary" width={96} of={pic} has={!!pic.images?.primary || (!ref && !!r.item.image)} /></span>
              <span class="s-two"><b>{r.item.title}</b><span>{rowLine(r.item, ref)}</span></span>
            </a>
            {#if !data.playlist.auto}<button type="button" class="s-b" data-pull aria-label="{t('Mehr')}: {r.item.title}" aria-haspopup="menu" onclick={(e) => rowMenu(e.currentTarget, data, n)}><Sign n="dots" /></button>{/if}
          </li>
        {/each}
      </ul>
      {#if data.next}<More at={data.rows.length} {more} />{/if}
    {:else}
      <State n="playlist" title={t('Hier ist noch nichts')} text={data.playlist.auto ? undefined : t('Leg Filme über „Mehr“ in die Liste.')} />
    {/if}
  </TitlePage>
  {#if naming}<NameSheet title={t('Umbenennen')} initial={title} action={t('Sichern')} save={rename} close={() => (naming = false)} />{/if}
{:else}
  <div class="content pad-top">
    <StateView state={view} retry={visit.load}>
      {#snippet skeleton()}
        <div class="sk" style="width: 260px; max-width: 100%; height: 28px"></div>
        {#each Array(4) as _, n (n)}<div class="sk wait"></div>{/each}
      {/snippet}
    </StateView>
  </div>
{/if}

<style>
  ul {
    padding: 0;
    list-style: none;
  }

  .mini {
    --r: var(--r-s);

    flex: none;
    width: var(--p-36);
    height: var(--p-54);
    overflow: hidden;
    background: var(--color-surface-raised);
  }

  .mini :global(img) {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }

  .lift {
    z-index: 2;
    background: var(--color-surface-raised);
    cursor: grabbing;
  }

  /* a finger on the dots pulls the row instead of the page */
  [data-pull] {
    touch-action: none;
  }

  .wait {
    max-width: var(--p-700);
    height: var(--p-54);
    margin-top: var(--p-16);
  }
</style>
