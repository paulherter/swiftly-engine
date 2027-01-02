<script lang="ts" generics="T extends { id: string }">
  // Rows with a grip: pulled with the pointer, or moved with the arrow keys, Home and End. `row` draws what stands beside the grip.
  import type { Snippet } from 'svelte';
  import { dropIndex, move } from '../home-layout';
  import { t } from '../i18n';
  import Sign from '../parts/Sign.svelte';
  let { rows, name, label, sw = false, row, commit }: { rows: T[]; name: (x: T) => string; /** what the list is called */ label: string; /** the rows end with a switch */ sw?: boolean; row: Snippet<[T]>; commit: (next: T[]) => Promise<unknown> } = $props();

  let live = $state('');
  const announce = (i: number) => (live = rows[i] ? t('{name}, Platz {n} von {total}', { name: name(rows[i]), n: i + 1, total: rows.length }) : '');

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
  function pull(e: PointerEvent) {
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

<div class="list" bind:this={list} role="list" aria-label={label}>
  {#each rows as r, i (r.id)}
    <div class="s-cell s-bare row" class:s-has-sw={sw} class:grab={drag?.from === i} class:moving={!!drag} role="listitem" style:transform={shift(i)}>
      {@render row(r)}
      <button
        type="button"
        class="grip"
        aria-label={t('{name} verschieben', { name: name(r) })}
        onkeydown={(e) => key(e, i)}
        onpointerdown={(e) => down(e, i)}
        onpointermove={pull}
        onpointerup={up}
        onpointercancel={() => (drag = null)}><Sign n="grip" /></button
      >
    </div>
  {/each}
</div>
<p class="sr" aria-live="polite">{live}</p>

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
