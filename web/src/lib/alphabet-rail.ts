// Layout of the A-Z strip (Player: swiftly-rules AlphabetIndex.condensed / entry_at, swiftly-desktop library_screen.rs rail_part).
// Which letters exist and where they start comes from the engine (GET /items/letters); this file only fits them into the height.

/** Row height beside a mouse; touch spreads the strip over the whole box. */
export const ROW_DESKTOP = 19;
/** The most letters per height that touch tries to show (14 pt per slot). */
export const SLOT_TOUCH = 14;

/** The strip when it does not fit: the first and the last letter stay, the rest is spread evenly (AlphabetIndex.condensed). */
export function condense(letters: string[], slots: number): string[] {
  const fitting = Math.max(2, Math.floor(slots));
  if (letters.length <= fitting) return letters;
  const last = letters.length - 1;
  const taken: number[] = [];
  for (let k = 0; k < fitting; k++) {
    const i = Math.round((k * last) / (fitting - 1));
    if (!taken.includes(i)) taken.push(i);
  }
  return taken.map((i) => letters[i]);
}

/** The entry under a point of the strip: `y` from 0 to `height` (AlphabetIndex.entry_at). */
export function entryAt(y: number, height: number, count: number): number {
  if (count <= 0 || height <= 0) return -1;
  return Math.min(count - 1, Math.max(0, Math.floor(y / (height / count))));
}

/** The letter a list position lies under: the last entry that starts at or before it. */
export function letterAt(entries: { letter: string; first: number }[], index: number): string | undefined {
  let found: string | undefined;
  for (const e of entries) {
    if (e.first <= index) found = e.letter;
    else break;
  }
  return found ?? entries[0]?.letter;
}
