/** The one switch: whether this player asks for the list. Off, everything is as it was without it. */
const LEVELS = false;
/** The browser tests (and who wants to try it) turn it on for one browser. */
export function levelsOn(): boolean {
  try {
    return LEVELS || localStorage.getItem('swiftly.player.levels') === '1';
  } catch {
    return LEVELS;
  }
}
