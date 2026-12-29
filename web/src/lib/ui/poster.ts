import { posterUrl, type OutsideSize } from '#lib/api/client';

type Want = string | null | undefined | { path: string | null | undefined; size: OutsideSize };
const pathOf = (w: Want) => (w && typeof w === 'object' ? w.path : w);
const sizeOf = (w: Want) => (w && typeof w === 'object' ? w.size : undefined);

/** Svelte action: lays the engine's poster over a tile once the tile comes near the window; without a poster or on failure the title stays. */
export function poster(node: HTMLElement, want: Want) {
  let path = pathOf(want);
  let alive = true;
  let near = false;
  const show = () => {
    const p = path;
    node.style.backgroundImage = '';
    node.classList.remove('has-art');
    if (!p || !near) return;
    void posterUrl(p, sizeOf(want)).then((u) => {
      if (!alive || !u || p !== path) return;
      node.style.backgroundImage = `url("${u}")`;
      node.classList.add('has-art');
    });
  };
  const seen = new IntersectionObserver(
    (l) => {
      if (!l.some((e) => e.isIntersecting)) return;
      seen.disconnect();
      near = true;
      show();
    },
    { rootMargin: '200px' }
  );
  seen.observe(node);
  return {
    update(next: Want) {
      want = next;
      if (pathOf(next) === path) return;
      path = pathOf(next);
      show();
    },
    destroy() {
      alive = false;
      seen.disconnect();
    }
  };
}
