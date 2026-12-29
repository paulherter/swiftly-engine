// The look of the subtitles as the settings show it: the account's choice over the one of this browser.
import type { MySettings } from '../api/me';
import { mergeLook, type AccountLook } from '../player/look-account';
import { DEFAULT_LOOK, readSubLook } from '../player/sublook';
import { readSubSize } from '../player/subsize';

export const STANDARD: AccountLook = { size: 'normal', look: DEFAULT_LOOK };
type Saved = Pick<MySettings, 'subtitleSize' | 'subtitleColour' | 'subtitleBackground' | 'subtitlePosition'>;
/** What is in force now. */
export const lookNow = (v: Partial<Saved>): AccountLook => mergeLook({ size: readSubSize(), look: readSubLook() }, v);
/** Whether it is another one than the standard look. */
export function ownLook(v: Partial<Saved>): boolean {
  const { size, look } = lookNow(v);
  return size !== STANDARD.size || look.colour !== DEFAULT_LOOK.colour || look.background !== DEFAULT_LOOK.background || look.position !== DEFAULT_LOOK.position;
}
