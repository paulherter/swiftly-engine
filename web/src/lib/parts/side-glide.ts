import { motion } from './motion';

// From one half to the other the side bar gets another width. The width is set once, and so is the layout; what is seen glides there by
// clip and shift alone. Everything sets off with the first picture of the new half.

/** What the clip takes away on the right of the side bar (px); less than nothing where it reaches beyond its box. */
const cut = (side: Element): number => Number(/^inset\(\S+ (-?[\d.]+)px/.exec(getComputedStyle(side).clipPath)?.[1] ?? 0);
/** How wide the side bar stands on the screen, also in the middle of a glide. */
export const sideEdge = (side: Element): number => side.getBoundingClientRect().width - cut(side);

let running: Animation[] = [];
/** Lets the side bar and what begins beside it glide from `old` to the width that is laid out now. */
export function glideSide(side: Element, old: number): void {
  for (const a of running) a.cancel();
  running = [];
  const way = old - side.getBoundingClientRect().width;
  if (Math.abs(way) < 1) return;
  const how = motion('page');
  const go = (e: Element | null | undefined, from: Keyframe, to: Keyframe) => void (e && running.push(e.animate([from, to], how)));
  go(side, { clipPath: `inset(0px ${-way}px 0px 0px)` }, { clipPath: 'inset(0px 0px 0px 0px)' });
  const shift = (e: Element | null | undefined) => go(e, { translate: `${way}px` }, { translate: '0px' });
  const top = document.querySelector('.topbar .s-top');
  shift(top?.firstElementChild);
  const find = top?.querySelector('.find');
  // The buttons on the right stay: a field that gets longer to the left comes out from under the side bar, or it would lie on them.
  if (way < 0) shift(find);
  else go(find, { clipPath: `inset(0px 0px 0px ${way}px)` }, { clipPath: 'inset(0px)' });
  shift(document.querySelector('.s-mini:not(.s-off)'));
}
