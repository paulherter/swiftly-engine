/** How long a secret stays on the screen. */
export const SECRET_MS = 60_000;

/** Calls `hide` once after `ms`. A browser may hold back timers of a page in the background, so the end is a point in time
 *  that is looked at again when the page comes back. Returns the way to stop it. */
export function hideAfter(hide: () => void, ms: number = SECRET_MS): () => void {
  const end = Date.now() + ms;
  const stop = () => {
    clearTimeout(timer);
    document.removeEventListener('visibilitychange', look);
  };
  const look = () => {
    if (Date.now() < end) return;
    stop();
    hide();
  };
  const timer = setTimeout(look, ms);
  document.addEventListener('visibilitychange', look);
  return stop;
}
