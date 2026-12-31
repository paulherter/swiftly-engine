<script lang="ts">
  import type { Snippet } from 'svelte';
  import { onMount } from 'svelte';
  import { calm, motion } from './motion';

  // The one modal sheet, as in Swiftly Player: on a phone it comes from below and follows the finger down to dismiss, on a wide window
  // it stands in the middle. The page behind it is dark. `end` is the row of words at the bottom. A click beside it and Esc close it.
  type Props = { title: string; close: () => void; children: Snippet; end?: Snippet; label?: string };
  let { title, close, children, end, label }: Props = $props();
  let dlg: HTMLDialogElement;
  const uid = $props.id();

  // Taking the sheet away from the page is not a dismissal: only the person closing it calls `close`.
  let mounted = true;
  // The second press of a double click that opened this window is not meant for what is beside it.
  let opened = 0;
  onMount(() => {
    dlg.showModal();
    opened = performance.now();
    // The browser would focus the first button; a field is what a person wants, and on a phone neither (the keyboard jumps up).
    const field = matchMedia('(hover: hover)').matches ? dlg.querySelector<HTMLElement>('input:not([type=checkbox]), textarea') : null;
    (field ?? dlg).focus({ preventScroll: true });
    return () => {
      mounted = false;
      dlg.close();
    };
  });

  const box = () => matchMedia('(min-width: 760px)').matches;
  let leaving = false;

  /** Where the sheet stands on the screen, also in the middle of coming. */
  const height = () => new DOMMatrixReadOnly(getComputedStyle(dlg).transform).m42;

  // Closing by a tap or a flick: the sheet leaves before the dialog closes, from where it is, down where it came from below.
  function dismiss() {
    if (leaving) return;
    leaving = true;
    if (calm()) return dlg.close();
    const [y, seen, dark] = [height(), getComputedStyle(dlg).opacity, getComputedStyle(dlg, '::backdrop').opacity];
    dlg.style.transition = 'none';
    dlg.style.transform = '';
    // Always faster than it came: the one in the middle fades, the one from below has a way to go.
    const how: KeyframeAnimationOptions = { ...motion(box() ? 'fade' : 'leave'), fill: 'forwards' };
    dlg.animate([{ opacity: dark }, { opacity: 0 }], { ...how, pseudoElement: '::backdrop' });
    dlg.animate(box() ? [{ opacity: seen }, { opacity: 0 }] : [{ transform: `translateY(${y}px)` }, { transform: 'translateY(100%)' }], how).finished.then(
      () => dlg.close(),
      () => dlg.close()
    );
  }

  // Drag on the title: 1:1 with the finger, a little resistance upwards; a flick or a long pull dismisses.
  let grab: { id: number; y0: number; /** where it was caught */ from: number; last: number; t: number; v: number } | null = null;
  let dy = 0;
  function down(e: PointerEvent) {
    if (grab || leaving || box() || (e.pointerType === 'mouse' && e.button !== 0)) return;
    // Caught while it still comes, or glides back: it stays where it is and follows from there.
    dy = height();
    grab = { id: e.pointerId, y0: e.clientY - dy, from: dy, last: e.clientY, t: e.timeStamp, v: 0 };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    dlg.style.transition = 'none';
    dlg.style.animation = 'none';
    dlg.style.transform = `translateY(${dy}px)`;
  }
  function move(e: PointerEvent) {
    if (!grab || e.pointerId !== grab.id) return;
    const d = e.clientY - grab.y0;
    dy = d >= 0 ? d : -Math.sqrt(-d) * 1.5;
    dlg.style.transform = `translateY(${dy}px)`;
    const dt = e.timeStamp - grab.t;
    if (dt > 0) grab.v = 0.7 * grab.v + 0.3 * ((e.clientY - grab.last) / dt);
    grab.last = e.clientY;
    grab.t = e.timeStamp;
  }
  function up(e: PointerEvent) {
    if (!grab || e.pointerId !== grab.id) return;
    const { v, from } = grab;
    grab = null;
    if ((dy > dlg.offsetHeight * 0.3 && dy - from > 8) || v > 0.5) {
      dy = 0;
      return dismiss();
    }
    // Back to rest, keeping the feel of the release.
    dlg.style.transition = 'transform var(--motion-sheet)';
    dlg.style.transform = '';
    dy = 0;
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog
  bind:this={dlg}
  class="s-sheet s-c"
  tabindex="-1"
  aria-labelledby={label ? undefined : `${uid}-t`}
  aria-label={label}
  onclose={() => mounted && close()}
  oncancel={(e) => {
    // The cancel of a file field inside bubbles up here and is no wish to close.
    if (e.target !== dlg) return;
    if (!calm() && !leaving) {
      e.preventDefault();
      dismiss();
    }
  }}
  onclick={(e) => {
    e.stopPropagation();
    if (e.target !== dlg) return; // also: a row that closed the sheet has already taken it away
    // By the time of the press, not of its handling, and as long as a system waits for the second one.
    if (e.detail > 1 || e.timeStamp - opened < 500) return;
    const r = dlg.getBoundingClientRect();
    if (e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom) return;
    if (!leaving) return dismiss();
    // While it goes, a press beside it is meant for the page: nobody waits for the end of a movement.
    dlg.close();
    document.elementFromPoint(e.clientX, e.clientY)?.closest<HTMLElement>('a, button, label, input')?.click();
  }}
>
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <h3 id="{uid}-t" onpointerdown={down} onpointermove={move} onpointerup={up} onpointercancel={up}>{title}</h3>
  <div class="s-in">{@render children()}</div>
  {#if end}<div class="s-end">{@render end()}</div>{/if}
</dialog>
