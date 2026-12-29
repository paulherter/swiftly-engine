/** Where the page keeps the display language the user chose in their settings ('auto' = follow the browser). */
export const LANG_KEY = 'swiftly.lang';

/** The display language the page starts with: the saved choice, else the browser's. */
export function chooseLang(saved: string | null, browser: string): 'de' | 'en' {
  if (saved === 'de' || saved === 'en') return saved;
  return browser.toLowerCase().startsWith('de') ? 'de' : 'en';
}
