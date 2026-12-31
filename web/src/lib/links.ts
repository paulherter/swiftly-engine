// Outside addresses the admin pages link to. Empty = the row is not shown (no dead link).
export const RELEASES_URL = 'https://github.com/paulherter/swiftly-engine/releases';

/** The part of the guide about use from outside. */
export const OUTSIDE_URL = 'https://github.com/paulherter/swiftly-engine/blob/main/docs/FAQ.md#can-i-use-it-outside-my-home';

/** What an error number means and what helps (made from docs/error-codes.json), in the language of the page. */
export const errorPage = (number: string, german: boolean) => `https://swiftlyplayer.com/${german ? 'de/' : ''}engine/docs/errors/#${number}`;

/** Where to get the Swiftly Player apps (store page or release page). Empty until a public page exists: the button is then not shown. */
export const PLAYER_URL = 'https://swiftlyplayer.com/';
