/** A time and a curve as they stand in a token. The build writes `.18s` where the source says `180ms`. */
export function readMotion(token: string): { ms: number; curve: string } {
  const [, n, unit, curve] = /^([\d.]+)(ms|s)\s+(.+)$/.exec(token.trim()) ?? [];
  return { ms: Math.round(Number(n ?? 0) * (unit === 's' ? 1000 : 1)), curve: curve ?? '' };
}
/** A movement of the tokens (`--motion-page`: how long, and the curve) for what is moved from a script. */
export function motion(name: 'page' | 'fade' | 'leave'): { duration: number; easing: string } {
  const { ms, curve } = readMotion(getComputedStyle(document.documentElement).getPropertyValue(`--motion-${name}`));
  // A browser that does not know the curve would refuse the whole movement.
  return { duration: ms, easing: curve && CSS.supports('transition-timing-function', curve) ? curve : 'ease-out' };
}
/** A page that is drawn for the first time can take longer than the whole movement, which would then be a jump. What moves stands at its
 *  start until two pictures in a row come quickly, and then sets off together; a slow machine does not wait longer than `most`. */
export function onceDrawn(moves: Animation[], most = 1200): void {
  for (const a of moves) a.pause();
  const end = performance.now() + most;
  let last = performance.now();
  let quick = 0;
  const look = () => {
    const now = performance.now();
    quick = now - last < 34 ? quick + 1 : 0;
    last = now;
    if (quick < 2 && now < end) return void requestAnimationFrame(look);
    // One that was called off meanwhile stays so.
    for (const a of moves) if (a.playState === 'paused') a.play();
  };
  requestAnimationFrame(look);
}
export const calm = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
