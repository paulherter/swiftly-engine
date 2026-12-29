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
export const calm = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
