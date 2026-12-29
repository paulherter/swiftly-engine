// The size of text subtitles (WebVTT): the four steps of the app. Kept per browser; ASS subtitles keep their own style.
export type SubSize = 'small' | 'normal' | 'large' | 'xlarge';
export const SUB_SIZES: SubSize[] = ['small', 'normal', 'large', 'xlarge'];
/** Share of the normal cue size (the Player's `swiftly-support/subtitle.rs`: Size::factor). */
export const SUB_SCALE: Record<SubSize, number> = { small: 0.8, normal: 1, large: 1.2, xlarge: 1.45 };
const KEY = 'swiftly.player.subsize';

export function readSubSize(storage?: Pick<Storage, 'getItem'>): SubSize {
  try {
    const v = (storage ?? localStorage).getItem(KEY);
    return SUB_SIZES.find((s) => s === v) ?? 'normal';
  } catch {
    return 'normal';
  }
}
export function writeSubSize(s: SubSize, storage?: Pick<Storage, 'setItem'>): void {
  try {
    (storage ?? localStorage).setItem(KEY, s);
  } catch {
    /* no storage: the choice lasts until the page closes */
  }
}
