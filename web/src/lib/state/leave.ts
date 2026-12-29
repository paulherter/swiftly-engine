// What one person leaves behind in this browser. The next person must see none of it: no list, no mark, no home row, no search word.
import { resolve } from '$app/paths';

type Store = Pick<Storage, 'removeItem' | 'key' | 'length'>;
const store = (which: 'localStorage' | 'sessionStorage'): Store | null => {
  try {
    return globalThis[which] ?? null;
  } catch {
    return null;
  }
};

/** Searches belong to a person. What belongs to the device stays: its id, the language, the volume, the look of subtitles. */
const OF_PERSON = ['swiftly-recent-searches'];

/** Clears what is kept between pages. In the tab's own store everything is about the person signed in (which areas they have, an open code). */
export function forgetPerson(local = store('localStorage'), tab = store('sessionStorage')): void {
  try {
    for (const k of OF_PERSON) local?.removeItem(k);
    if (!tab) return;
    const keys = Array.from({ length: tab.length }, (_, i) => tab.key(i));
    for (const k of keys) if (k?.startsWith('swiftly')) tab.removeItem(k);
  } catch {
    /* no storage: nothing is kept */
  }
}

/**
 * Opens a page from scratch. Lists, marks and rows live in many modules, and answers may still be on their way:
 * loading the page anew is the one way that surely leaves nothing of them. Never comes back.
 */
export function startOver(path: '/' | '/login'): Promise<never> {
  forgetPerson();
  // An answer arriving in the last moment may write its flag once more.
  addEventListener('pagehide', () => forgetPerson(), { once: true });
  history.replaceState(null, '', resolve(path));
  location.reload();
  return new Promise<never>(() => {});
}
