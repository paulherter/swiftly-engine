<script lang="ts">
  import { onMount } from 'svelte';
  import { v1 } from '#lib/api/client';
  import { meApi, type HomeLayoutRow } from '#lib/api/me';
  import { arrangeHome, dropIndex, isCustom, latestId, move, setHidden, toSave, ARRIVED, CONTINUE, MINE, NEXT_UP, type Row, type Section } from '#lib/home-layout';
  import { savedLang, t } from '#lib/i18n';
  import { LANG_KEY } from '#lib/i18n/lang';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import { UI_LANGUAGES } from '#lib/settings-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import { mine } from '#lib/settings/mine.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import { homeWithoutShelves } from '#lib/state/shelves';
  import type { UiLanguage } from '#lib/api/me';

  /** The texts are chosen when the page starts, so the choice also sits in this browser and the page starts again. */
  async function language(choice: UiLanguage) {
    if (!(await mine.save({ language: choice }))) return;
    try {
      if (choice === 'auto') localStorage.removeItem(LANG_KEY);
      else localStorage.setItem(LANG_KEY, choice);
    } catch {
      /* no storage: the choice still lives on the server */
    }
    location.reload();
  }

  type Data = { available: Section[]; saved: HomeLayoutRow[] };
  let view = $state<Load<Data>>(loading);
  let rows = $state<Row[]>([]);
  let saved: HomeLayoutRow[] = [];
  let available = $state<Section[]>([]);
  let live = $state('');

  async function fetchData(): Promise<Data> {
    const [all, libs, layout] = await Promise.all([v1.home(), v1.libraries(), meApi.homeLayout()]);
    const home = homeWithoutShelves(all, libs);
    const asks = !!all.requests;
    const sections: Section[] = [
      ...(asks ? [{ id: ARRIVED, label: t('Anfrage ist da') }] : []),
      { id: CONTINUE, label: t('Weiterschauen') },
      { id: NEXT_UP, label: t('Nächste Folge') },
      ...(asks ? [{ id: MINE, label: t('Meine Anfragen') }] : []),
      ...home.latest.map((r) => ({ id: latestId(r.libraryId), label: t('Zuletzt in {name}', { name: r.name }) }))
    ];
    return { available: sections, saved: layout.sections };
  }
  async function load() {
    view = loading;
    view = await settle(fetchData);
    if (view.kind === 'ready') {
      available = view.data.available;
      saved = view.data.saved;
      rows = arrangeHome(available, saved);
    }
  }
  onMount(() => void load());

  const custom = $derived(isCustom(rows, available));

  const no = () => toast(t('Das hat nicht geklappt'), 'warn');
  async function commit(next: Row[]) {
    const before = rows;
    rows = next;
    try {
      saved = (await meApi.saveHomeLayout(toSave(next, saved))).sections;
    } catch {
      rows = before;
      no();
    }
  }
  async function reset() {
    try {
      saved = (await meApi.resetHomeLayout()).sections;
      rows = arrangeHome(available, saved);
    } catch {
      no();
    }
  }
  const announce = (i: number) => (live = t('{name}, Platz {n} von {total}', { name: rows[i]?.label ?? '', n: i + 1, total: rows.length }));

  // Keyboard: the grip is a button; arrow keys move the row, Home and End jump.
  function key(e: KeyboardEvent, i: number) {
    const to = e.key === 'ArrowUp' ? i - 1 : e.key === 'ArrowDown' ? i + 1 : e.key === 'Home' ? 0 : e.key === 'End' ? rows.length - 1 : -1;
    if (to < 0) return;
    e.preventDefault();
    const next = move(rows, i, to);
    if (next === rows) return;
    void commit(next).then(() => announce(Math.max(0, Math.min(rows.length - 1, to))));
  }

  // Pointer: the grabbed row follows the finger by transform only; the others make room; the move is committed on release.
  let drag = $state<{ from: number; to: number; dy: number; h: number } | null>(null);
  let list: HTMLElement | undefined = $state();
  let startY = 0;
  function down(e: PointerEvent, i: number) {
    if (e.button !== 0 || !list) return;
    const els = list.querySelectorAll<HTMLElement>('.row');
    const h = els.length > 1 ? els[1].getBoundingClientRect().top - els[0].getBoundingClientRect().top : els[0].getBoundingClientRect().height;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    startY = e.clientY;
    drag = { from: i, to: i, dy: 0, h };
  }
  function moveP(e: PointerEvent) {
    if (!drag) return;
    const dy = Math.max(-drag.from * drag.h, Math.min((rows.length - 1 - drag.from) * drag.h, e.clientY - startY));
    drag = { ...drag, dy, to: dropIndex(drag.from, dy, drag.h, rows.length) };
  }
  function up() {
    if (!drag) return;
    const { from, to } = drag;
    drag = null;
    if (from !== to) void commit(move(rows, from, to)).then(() => announce(to));
  }
  const shift = (i: number): string => {
    if (!drag) return '';
    if (i === drag.from) return `translate3d(0, ${drag.dy}px, 0)`;
    if (drag.from < i && i <= drag.to) return `translate3d(0, ${-drag.h}px, 0)`;
    if (drag.to <= i && i < drag.from) return `translate3d(0, ${drag.h}px, 0)`;
    return '';
  };
</script>

<Wait view={mine.view.kind === 'ready' ? view : mine.view} again={() => (void mine.again(), void load())}>
  {#snippet children()}
    <Cells title={t('Aussehen')}><Choice n="globe" title={t('Sprache')} list={UI_LANGUAGES.map((l) => [l.id, t(l.label)])} value={(savedLang() ?? 'auto') as UiLanguage} change={(l) => void language(l)} /></Cells>
    <Cells title={t('Startseite')}>
      <div class="list" bind:this={list} role="list" aria-label={t('Zeilen der Startseite')}>
        {#each rows as r, i (r.id)}
          <div class="s-cell s-bare s-has-sw row" class:grab={drag?.from === i} class:moving={!!drag} role="listitem" style:transform={shift(i)}>
            <span class="s-ct"><b>{r.label}</b></span>
            <button type="button" role="switch" aria-label={r.label} aria-checked={!r.hidden} onclick={() => void commit(setHidden(rows, r.id, !r.hidden))}><span class="s-sw"><i></i></span></button>
            <button
              type="button"
              class="grip"
              aria-label={t('{name} verschieben', { name: r.label })}
              onkeydown={(e) => key(e, i)}
              onpointerdown={(e) => down(e, i)}
              onpointermove={moveP}
              onpointerup={up}
              onpointercancel={() => (drag = null)}><Sign n="grip" /></button
            >
          </div>
        {:else}<Cell tone="nix" title={t('Hier gibt es noch keine Zeilen.')} />{/each}
      </div>
    </Cells>
    <Cells><Cell n="reload" title={t('Zurücksetzen')} disabled={!custom} onclick={() => void reset()} /></Cells>
    <p class="sr" aria-live="polite">{live}</p>
  {/snippet}
</Wait>

<style>
  .row {
    background: var(--color-surface-group);
  }

  /* While one row is pulled the others make room; let go, they stand in their new order at once. */
  .row.moving:not(.grab) {
    transition: transform var(--time-select) var(--ease-spring);
  }

  .row.grab {
    z-index: 2;
    background: var(--color-surface-raised);
    transition: none;
  }

  .grip {
    --s: var(--p-18);
    flex: none;
    display: grid;
    place-items: center;
    width: var(--p-28);
    height: var(--p-44);
    margin: calc(-1 * var(--p-8)) calc(-1 * var(--p-8)) calc(-1 * var(--p-8)) 0;
    color: var(--color-text-tertiary);
    cursor: grab;
    touch-action: none;
  }

  .grab .grip {
    cursor: grabbing;
  }

  /* In the window of the settings the grip stands first, as in the Mac app. */
  @media (min-width: 760px) {
    .grip {
      order: -1;
      margin-inline: calc(-1 * var(--p-8)) calc(-1 * var(--p-4));
    }
  }

  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }

  @media (prefers-reduced-motion: reduce) {
    .row.moving:not(.grab) {
      transition: none;
    }
  }
</style>
