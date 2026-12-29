// The look of text subtitles beyond their size (the Player's "Untertitel-Aussehen": Hintergrund, Farbe, Position).
// Kept per browser like the size (`subsize.ts`); ASS and picture subtitles keep their own look.
export type SubColour = 'white' | 'yellow' | 'grey';
export type SubPosition = 'bottom' | 'raised';
/** `background` = the dark box. Without it the text has a soft shadow, or with `bare` only its outline. */
export type SubLook = { colour: SubColour; background: boolean; bare?: boolean; position: SubPosition };
/** What stands behind the text, as one choice: "Ohne", "Schatten", "Fläche". */
export type SubGround = 'none' | 'shadow' | 'box';
export const SUB_GROUNDS: SubGround[] = ['none', 'shadow', 'box'];
export const groundOf = (l: SubLook): SubGround => (l.background ? 'box' : l.bare ? 'none' : 'shadow');
export const withGround = (l: SubLook, g: SubGround): SubLook => ({ colour: l.colour, background: g === 'box', ...(g === 'none' && { bare: true }), position: l.position });

export const SUB_COLOURS: SubColour[] = ['white', 'yellow', 'grey'];
export const SUB_POSITIONS: SubPosition[] = ['bottom', 'raised'];
/** The Player's values (`swiftly-support/subtitle.rs`: Colour::rgb). */
export const SUB_RGB: Record<SubColour, string> = { white: '#ffffff', yellow: '#ffe45c', grey: '#cccccc' };
/** "Höher" lifts the text by 7 percent of the picture height. */
export const RAISE_PERCENT = 7;
/** Today's look: white on a dark box at the bottom. */
export const DEFAULT_LOOK: SubLook = { colour: 'white', background: true, position: 'bottom' };

const KEY = 'swiftly.player.sublook';

export function normalizeLook(raw: unknown): SubLook {
  const o = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
  const background = typeof o.background === 'boolean' ? o.background : DEFAULT_LOOK.background;
  return {
    colour: SUB_COLOURS.find((c) => c === o.colour) ?? DEFAULT_LOOK.colour,
    background,
    ...(!background && o.bare === true && { bare: true }),
    position: SUB_POSITIONS.find((p) => p === o.position) ?? DEFAULT_LOOK.position
  };
}

export function readSubLook(storage?: Pick<Storage, 'getItem'>): SubLook {
  try {
    return normalizeLook(JSON.parse((storage ?? localStorage).getItem(KEY) ?? 'null'));
  } catch {
    return DEFAULT_LOOK;
  }
}
export function writeSubLook(l: SubLook, storage?: Pick<Storage, 'setItem'>): void {
  try {
    (storage ?? localStorage).setItem(KEY, JSON.stringify(l));
  } catch {
    /* no storage: the choice lasts until the page closes */
  }
}

/** The values the cue overlay reads (`cuebox.ts`): `--sub-color`, `--sub-bg` (the dark box) and `--sub-shadow`. */
export function lookVars(l: SubLook): Record<string, string> {
  return {
    '--sub-color': SUB_RGB[l.colour],
    '--sub-bg': l.background ? 'rgba(0, 0, 0, 0.8)' : 'transparent',
    '--sub-shadow': l.background || l.bare ? 'none' : '0 0 3px #000, 0 0 3px #000, 0 1px 4px rgba(0, 0, 0, 0.9)'
  };
}
