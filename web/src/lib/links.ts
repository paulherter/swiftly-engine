// Outside addresses the admin pages link to. Empty = the row is not shown (no dead link).
export const RELEASES_URL = 'https://github.com/paulherter/swiftly-engine/releases';

/** The part of the guide about use from outside. */
export const OUTSIDE_URL = 'https://github.com/paulherter/swiftly-engine/blob/main/docs/FAQ.md#can-i-use-it-outside-my-home';

/** What an error number means and what helps (made from docs/error-codes.json), in the language of the page. */
export const errorPage = (number: string, german: boolean) => `https://swiftlyplayer.com/${german ? 'de/' : ''}engine/docs/errors/#${number}`;

/** Where to get the Swiftly Player apps. */
export const PLAYER_URL = 'https://swiftlyplayer.com/';

type Shop = 'apple' | 'android' | 'web';
type Places = { web: string; webDe: string } & Partial<Record<Exclude<Shop, 'web'>, string>>;
/** Where each app is to be had. A device without a shop here is led to the website. Once Swiftly Music is in a shop, its address is one line. */
const APPS: Record<'player' | 'music', Places> = {
  player: {
    apple: 'https://apps.apple.com/app/id6806824067',
    android: 'https://play.google.com/store/apps/details?id=de.paulherter.swiftly',
    web: PLAYER_URL,
    webDe: 'https://swiftlyplayer.com/de/'
  },
  music: {
    web: 'https://swiftlyplayer.com/music/',
    webDe: 'https://swiftlyplayer.com/de/music/'
  }
};

/** The shop of the device a browser runs on. An iPad calls itself a Mac: both have the App Store. */
const shopOf = (agent: string): Shop => (/Android/i.test(agent) ? 'android' : /iPhone|iPad|iPod|Macintosh/i.test(agent) ? 'apple' : 'web');

/** Where this device gets the app. `loads`: the app can be loaded there; otherwise the page only shows it. */
export function appPlace(app: 'player' | 'music', agent: string, german: boolean): { href: string; loads: boolean } {
  const shop = shopOf(agent);
  const at = shop === 'web' ? undefined : APPS[app][shop];
  return { href: at ?? (german ? APPS[app].webDe : APPS[app].web), loads: app === 'player' || !!at };
}

/** A name, the same in every language. */
export const appName = (music: boolean): string => (music ? 'Swiftly Music' : 'Swiftly Player');
