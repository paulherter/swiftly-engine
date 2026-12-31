import { page } from '$app/state';
import { calm, motion } from './motion';

/** Pages of music that follow one another in the side bar. */
const LEAVES = /^\/music\/(album|artist|playlist|mix|liked)\b/;

/**
 * `out:over|global`: the page that goes lies over the one that comes, exactly where it was on the screen, and fades out there. The new
 * page is whole below it from the first picture on, so nothing moves and nothing flashes. Only between two such pages.
 */
export function over(node: HTMLElement): { duration: number; easing?: (t: number) => number; css?: (t: number) => string } {
  if (calm() || !LEAVES.test(page.route.id ?? '')) return { duration: 0 };
  const at = node.getBoundingClientRect();
  // Nobody can reach it any more, and it is not the page for whoever asks for its name.
  node.inert = true;
  node.setAttribute('aria-hidden', 'true');
  for (const e of node.querySelectorAll('[data-name]')) e.removeAttribute('data-name');
  Object.assign(node.style, { position: 'fixed', top: '0', left: '0', width: `${at.width}px`, zIndex: '3', pointerEvents: 'none' });
  // An ancestor may be what "fixed" is measured from.
  const now = node.getBoundingClientRect();
  Object.assign(node.style, { top: `${at.top - now.top}px`, left: `${at.left - now.left}px` });
  return { duration: motion('page').duration, easing: (t) => 1 - (1 - t) ** 2, css: (t) => `opacity: ${t}` };
}
