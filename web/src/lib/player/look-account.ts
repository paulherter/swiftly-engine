// The subtitle look (size, colour, background, position) lives on the account (`/me/settings`), so every browser and
// device shows the same. The value in this browser (`sublook.ts`, `subsize.ts`) stays the fallback: it is what shows
// while the server is not asked yet or does not answer, and it is refreshed from the account.
import { meApi, type MySettings, type MySettingsPatch } from '../api/me';
import { SUB_COLOURS, SUB_POSITIONS, type SubLook } from './sublook';
import { SUB_SIZES, type SubSize } from './subsize';

// The account knows three sizes and "box or no box". "Sehr groß" and "Ohne" are kept there as their nearest ("Groß", no box) and
// stay whole in the browser that chose them.
export type AccountLook = { size: SubSize; look: SubLook };

type Server = Pick<MySettings, 'subtitleSize' | 'subtitleColour' | 'subtitleBackground' | 'subtitlePosition'>;

/** The account's choice over the browser's, field by field; a field the account never set (null) keeps the browser value. */
export function mergeLook(local: AccountLook, s: Partial<Server> | null | undefined): AccountLook {
  if (!s) return local;
  const size = SUB_SIZES.find((v) => v === s.subtitleSize) ?? local.size;
  const background = typeof s.subtitleBackground === 'boolean' ? s.subtitleBackground : local.look.background;
  return {
    size: size === 'large' && local.size === 'xlarge' ? 'xlarge' : size,
    look: {
      colour: SUB_COLOURS.find((v) => v === s.subtitleColour) ?? local.look.colour,
      background,
      ...(!background && local.look.bare && { bare: true }),
      position: SUB_POSITIONS.find((v) => v === s.subtitlePosition) ?? local.look.position
    }
  };
}

/** What changed, as the settings route takes it. */
export function lookPatch(change: { size?: SubSize; look?: Partial<SubLook> }): MySettingsPatch {
  const p: MySettingsPatch = {};
  if (change.size) p.subtitleSize = change.size === 'xlarge' ? 'large' : change.size;
  if (change.look?.colour) p.subtitleColour = change.look.colour;
  if (change.look?.background !== undefined) p.subtitleBackground = change.look.background;
  if (change.look?.position) p.subtitlePosition = change.look.position;
  return p;
}

/** The look of the account over the browser's; the browser's own when the server does not answer. */
export async function loadAccountLook(local: AccountLook, read: () => Promise<Server> = meApi.settings): Promise<AccountLook> {
  try {
    return mergeLook(local, await read());
  } catch {
    return local;
  }
}

/** Saves a change on the account; a failure is silent, the browser value already holds it. */
export async function saveAccountLook(change: { size?: SubSize; look?: Partial<SubLook> }, send: (p: MySettingsPatch) => Promise<unknown> = meApi.saveSettings): Promise<boolean> {
  const p = lookPatch(change);
  if (Object.keys(p).length === 0) return true;
  try {
    await send(p);
    return true;
  } catch {
    return false;
  }
}
