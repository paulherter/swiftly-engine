<script lang="ts">
  import { tick } from 'svelte';
  import type { TrackRow } from '../../api/music';
  import { t } from '../../i18n';
  import { trackArtist } from '../../music-rules';
  import Sign from '../../parts/Sign.svelte';
  import Cover from './Cover.svelte';
  import Names from './Names.svelte';
  import { people } from './song-menu';

  // Songs whose order one may change: what follows in the queue, a playlist while it is edited. The handle moves a row (pulled, or with
  // the arrow keys); a press plays it (`onplay`); "…" and the right click open its menu, or the minus takes it out (`onremove`).
  type Row = { id: string | number; track: TrackRow };
  let { rows, onmove, onplay, onmenu, onremove }: { rows: Row[]; onmove: (id: Row['id'], to: number) => void; onplay?: (id: Row['id']) => void; onmenu?: (b: HTMLElement, row: Row) => void; onremove?: (id: Row['id']) => void } = $props();

  let drag = $state<{ id: Row['id']; from: number; dy: number; h: number } | null>(null);

  function down(e: PointerEvent, id: Row['id'], i: number) {
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    const row = (e.currentTarget as HTMLElement).closest('li') as HTMLElement;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    drag = { id, from: i, dy: 0, h: row.offsetHeight };
    startY = e.clientY;
  }
  let startY = 0;
  function move(e: PointerEvent) {
    if (!drag) return;
    const min = -drag.from * drag.h;
    const max = (rows.length - 1 - drag.from) * drag.h;
    drag = { ...drag, dy: Math.min(max, Math.max(min, e.clientY - startY)) };
  }
  function up() {
    if (!drag) return;
    const to = drag.from + Math.round(drag.dy / drag.h);
    const id = drag.id;
    const from = drag.from;
    drag = null;
    if (to !== from) onmove(id, to);
  }
  async function key(e: KeyboardEvent, id: Row['id'], i: number) {
    const d = e.key === 'ArrowUp' ? -1 : e.key === 'ArrowDown' ? 1 : 0;
    if (!d) return;
    e.preventDefault();
    const to = Math.min(rows.length - 1, Math.max(0, i + d));
    if (to === i) return;
    const grip = e.currentTarget as HTMLElement;
    onmove(id, to);
    // The row that moves in the page loses the focus on its way.
    await tick();
    grip.focus();
  }
  // Rows that the dragged one passes slide out of its way (transform only).
  const shift = (i: number) => {
    if (!drag || i === drag.from) return 0;
    const to = drag.from + Math.round(drag.dy / drag.h);
    if (drag.from < i && i <= to) return -drag.h;
    if (to <= i && i < drag.from) return drag.h;
    return 0;
  };
</script>

<ol class="s-queue">
    {#each rows as e, i (e.id)}
      <li class="s-qrow s-c" class:s-lift={drag?.id === e.id} class:s-aside={!!drag && drag.id !== e.id} style:transform={drag ? `translateY(${drag.id === e.id ? drag.dy : shift(i)}px)` : undefined} oncontextmenu={(ev) => onmenu && (ev.preventDefault(), onmenu?.(ev.currentTarget.querySelector<HTMLElement>('.s-dots')!, e))}>
        {#if onremove}<button type="button" class="s-dots s-warn" aria-label={t('{title} entfernen', { title: e.track.title })} onclick={() => onremove(e.id)}><Sign n="minus" s={20} /></button>{/if}
        {#if onplay}<button type="button" class="s-hit" aria-label={t('{title} abspielen', { title: e.track.title })} onclick={() => onplay(e.id)}></button>{/if}
        <span class="s-art s-c"><Cover cover={e.track.cover} name={e.track.title} width={96} /></span>
        <span class="s-words"><b>{e.track.title}</b><span class="s-by"><Names people={people(e.track)} or={trackArtist(e.track)} /></span></span>
        {#if onmenu}<button type="button" class="s-dots" aria-label={t('Mehr zu {title}', { title: e.track.title })} aria-haspopup="menu" aria-expanded="false" onclick={(ev) => onmenu(ev.currentTarget, e)}><Sign n="dots" s={20} /></button>{/if}
        <button
          type="button"
          class="s-grip"
          aria-label={t('{title} verschieben, mit den Pfeiltasten', { title: e.track.title })}
          onpointerdown={(ev) => down(ev, e.id, i)}
          onpointermove={move}
          onpointerup={up}
          onpointercancel={up}
          onkeydown={(ev) => void key(ev, e.id, i)}><Sign n="equals" s={20} /></button
        >
      </li>
    {/each}
  </ol>
