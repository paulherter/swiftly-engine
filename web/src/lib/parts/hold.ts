/**
 * The second way into a tile or a row: a right click, the menu key, or a finger that stays on it for half a second
 * (iPhone and iPad have no event of their own for that). The click that follows a long press does nothing.
 */
export function hold(el: HTMLElement, open: (el: HTMLElement) => void) {
  let timer = 0;
  let from = { x: 0, y: 0 };
  let held = 0;
  const stop = () => clearTimeout(timer);
  const run = () => {
    held = Date.now();
    open(el);
  };
  const on: [string, (e: never) => void][] = [
    ['contextmenu', (e: MouseEvent) => {
      e.preventDefault();
      stop();
      // Android sends this on its own after a long press: one menu, not two.
      if (Date.now() - held > 600) run();
    }],
    ['touchstart', (e: TouchEvent) => {
      stop();
      if (e.touches.length > 1) return;
      from = { x: e.touches[0].clientX, y: e.touches[0].clientY };
      timer = window.setTimeout(run, 500);
    }],
    ['touchmove', (e: TouchEvent) => Math.hypot(e.touches[0].clientX - from.x, e.touches[0].clientY - from.y) > 8 && stop()],
    ['touchend', (e: TouchEvent) => {
      stop();
      if (held && Date.now() - held < 5000) e.preventDefault();
      held = 0;
    }],
    ['touchcancel', stop]
  ];
  for (const [name, f] of on) el.addEventListener(name, f as EventListener, { passive: name === 'touchstart' || name === 'touchmove' });
  return {
    update: (next: (el: HTMLElement) => void) => void (open = next),
    destroy: () => {
      stop();
      for (const [name, f] of on) el.removeEventListener(name, f as EventListener);
    }
  };
}
