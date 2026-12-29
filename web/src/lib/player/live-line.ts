// Many providers allow one stream: the next one opens only when the last one is closed. Kept outside the player page,
// which is made anew for every channel.
let free: Promise<unknown> = Promise.resolve();

/** Resolves when no stream of this window is open or on its way any more. */
export const lineFree = () => free;

/** The line stays taken until `until` is over, however that ends. */
export function holdLine(until: Promise<unknown>): void {
  free = Promise.allSettled([free, until]);
}
