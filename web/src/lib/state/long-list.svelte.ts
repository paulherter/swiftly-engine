import { untrack } from 'svelte';
import { WHOLE, depthOf, laid, shapeOf, stretch, type GridShape } from '../long-grid';

/** What stands of a long list that only grows at its end (songs, albums, artists): the rows near the window and those around the one
 *  with the focus. The list takes `onfocusin` and `onfocusout`, `height` as its least height and the room above and below as its padding. */
export class LongList {
  el = $state<HTMLElement>();
  #total: () => number;
  #shape = $state.raw<GridShape>();
  #passed = $state(0); // px of the list above the window
  #high = $state(innerHeight);
  #held = $state(-1); // the place of the row that has the focus
  part = $derived.by(() => laid(stretch(this.#total(), this.#shape, this.#passed, this.#high), this.#total(), this.#shape, this.#held));
  /** How high the whole list is. Between the rows that go and those that come it would be shorter for a moment, and a window at its end
   *  would be moved up. */
  height = $derived.by(() => {
    const s = this.#shape;
    return s && this.#total() > WHOLE ? Math.ceil(this.#total() / s.cols) * s.pitch - s.gap : 0;
  });
  /** The places that are built; `null` is the room between two stretches. */
  places = $derived.by(() => this.part.runs.flatMap((r, n) => [...(n ? [null] : []), ...Array.from({ length: r.to - r.from }, (_, i) => r.from + i)]));

  /** `one`: what a row or a tile is called. */
  constructor(total: () => number, one: string) {
    this.#total = total;
    $effect(() => {
      const el = this.el;
      if (!el) return;
      const look = () => ([this.#passed, this.#high] = [scrollY - depthOf(el), innerHeight]);
      const measure = () => {
        const s = shapeOf(el, one);
        if (s && (s.cols !== this.#shape?.cols || s.pitch !== this.#shape.pitch)) this.#shape = s;
        look();
      };
      untrack(measure);
      const ro = new ResizeObserver(measure);
      ro.observe(el);
      addEventListener('scroll', look, { passive: true });
      addEventListener('resize', look);
      return () => {
        ro.disconnect();
        removeEventListener('scroll', look);
        removeEventListener('resize', look);
      };
    });
  }

  onfocus = (e: FocusEvent & { currentTarget: HTMLElement }): void => {
    // From row to row the next one says so itself; a window that goes to the back keeps its focus.
    if (e.type === 'focusout' && (e.currentTarget.contains(e.relatedTarget as Node | null) || e.currentTarget.contains(document.activeElement))) return;
    const row = e.type === 'focusin' ? [...e.currentTarget.children].findIndex((c) => c.contains(e.target as Node)) : -1;
    this.#held = this.places[row] ?? -1;
  };
}
