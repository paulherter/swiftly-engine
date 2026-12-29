import { onDestroy, untrack } from 'svelte';
import type { MusicCover } from '../api/music';

/**
 * What a page is tinted with, in both halves. Player: `light` is the soft light at the top, `tone` the ground of a title page, both by
 * their hue (degrees). Music: the page's cover, the green of the liked songs, a soft light made of a cover. Or nothing.
 */
export type GroundLook = { kind: 'plain' } | { kind: 'light' | 'tone'; hue: number } | { kind: 'heart' } | { kind: 'cover' | 'glow'; cover: MusicCover };
export type GroundSheet = { id: number; look: GroundLook; /** the address of its page: only the page that is open moves its light */ page: string; /** its picture is there, it may come in */ seen: boolean };

export const plain: GroundLook = { kind: 'plain' };
const same = (a: GroundLook, b: GroundLook) => JSON.stringify(a) === JSON.stringify(b);

/**
 * The one ground behind every page (ui/Ground.svelte), as in Music on the Mac (WideGround.swift): a pile of opaque sheets. The new colour
 * comes in on top of the old one, which lies still until it is covered, so the way from one to the other never gets lighter or darker
 * than the two are. A colour nobody knows yet leaves the old one standing.
 */
class Ground {
  sheets = $state.raw<GroundSheet[]>([{ id: 0, look: plain, page: '', seen: true }]);
  page = '';
  #known = new Map<string, GroundLook>();
  #owner: object | undefined;
  #out: ReturnType<typeof setTimeout> | undefined;

  /** Another page is open. The colour it had the last time is there at once; the page itself may still correct it. */
  open(page: string): void {
    if (page === this.page) return;
    this.page = page;
    const look = this.#known.get(page);
    if (look) this.lay(look);
  }
  lay(look: GroundLook): void {
    this.#known.set(this.page, look);
    const last = this.sheets[this.sheets.length - 1];
    if (last.page === this.page && same(last.look, look)) return;
    this.sheets = [...this.sheets.filter((s) => s.seen), { id: last.id + 1, look, page: this.page, seen: !('cover' in look) }];
  }
  seen(id: number): void {
    this.sheets = this.sheets.map((s) => (s.id === id ? { ...s, seen: true } : s));
  }
  /** A sheet covers all of the page: what lies under it goes. */
  covered(id: number): void {
    this.sheets = this.sheets.filter((s) => s.id >= id);
  }
  claim(me: object, look: GroundLook | undefined): void {
    this.#owner = me;
    clearTimeout(this.#out);
    if (look) this.lay(look);
  }
  /** A page that has gone. The next one may already have spoken; one that says nothing has a plain ground, after a moment. */
  leave(me: object): void {
    if (this.#owner !== me) return;
    this.#owner = undefined;
    clearTimeout(this.#out);
    this.#out = setTimeout(() => this.lay(plain), 300);
  }
}
export const ground = new Ground();

/** For a component: its ground while it is there. `undefined`: not known yet, what is there stays. */
export function stands(look: () => GroundLook | undefined): void {
  const me = {};
  $effect(() => {
    const l = look();
    untrack(() => ground.claim(me, l));
  });
  onDestroy(() => ground.leave(me));
}
/** The same by a hue: `null` is no colour, `undefined` not known yet. */
export const shines = (kind: 'light' | 'tone', hue: () => number | null | undefined): void =>
  stands(() => ((h) => (h === undefined ? undefined : h === null ? plain : { kind, hue: h }))(hue()));

/**
 * For the large picture of a page (`use:leaves`): a page goes in one step, its picture stays behind on the ground, where it was last
 * seen, and fades out there as softly as it came.
 */
export function leaves(el: HTMLElement) {
  // What was last on the screen: once the page is gone, nobody can ask the picture any more.
  let [y, right, width, height, opacity, frame] = [scrollY, 0, 0, 0, 0, 0];
  const scrolled = () => (y = scrollY);
  addEventListener('scroll', scrolled, { passive: true });
  const size = new ResizeObserver(() => {
    [width, height] = [el.offsetWidth, el.offsetHeight];
    right = document.documentElement.clientWidth - el.getBoundingClientRect().right;
  });
  size.observe(el);
  const look = () => {
    opacity = 1;
    for (let e: HTMLElement | null = el; e; e = e.parentElement) opacity *= Number(getComputedStyle(e).opacity);
    // Only while it is still coming in.
    if (opacity < 1) frame = requestAnimationFrame(look);
  };
  frame = requestAnimationFrame(look);
  return {
    destroy() {
      removeEventListener('scroll', scrolled);
      size.disconnect();
      cancelAnimationFrame(frame);
      const stage = document.querySelector('.s-ground:not(.s-over)');
      if (!stage || !opacity || y >= height || matchMedia('(prefers-reduced-motion: reduce)').matches) return;
      el.classList.add('gone');
      Object.assign(el.style, { top: `${-y}px`, right: `${right}px`, width: `${width}px`, height: `${height}px` });
      el.style.setProperty('--from', `${opacity}`);
      const away = () => el.remove();
      el.addEventListener('animationend', away);
      el.addEventListener('animationcancel', away);
      stage.append(el);
    }
  };
}
