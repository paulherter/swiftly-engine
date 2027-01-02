import { v1 } from '../api/client';

const KEY = 'swiftly.features';
function stored(): string[] {
  try {
    const v = JSON.parse(sessionStorage.getItem(KEY) ?? '[]');
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
  } catch {
    return [];
  }
}

/** The names the beta hides unless the hidden "Advanced" switch is on or the install already used them (see engine-core advanced.rs). */
export const HIDDEN_FEATURES = ['scrobbling', 'books', 'channel-packs', 'wish-cleanup', 'wish-overrides', 'hooks', 'delete-files', 'convert-limits'] as const;
export type HiddenFeature = (typeof HIDDEN_FEATURES)[number];

/** Whether a hidden feature is on: `features` of GET /system lists exactly the ones that are. Until the server answered, the last
 *  known list of this tab counts, so a page does not flash in and out. Only pages and nav entries read this; the server hides the routes itself. */
class Features {
  list = $state<string[]>(stored());
  ready = $state(false);
  #asking: Promise<void> | undefined;
  /** Music can be asked for: a Lidarr (or another service) is connected and on. */
  get music(): boolean {
    return this.list.includes('music-requests');
  }
  /** The music switch of the server (`SWIFTLY_MUSIC`): Soulseek and Usenet, "Musik holen" in the settings. */
  get musicFetch(): boolean {
    return this.list.includes('music-fetch');
  }
  /** The music half of the browser with the switch at the top: one's own music, whatever `music` says. Only an older server does not name it. */
  get musicPages(): boolean {
    return this.list.includes('music-pages');
  }
  /** This version may delete a title with its files; who may is asked of the person (administrators only). */
  get deleteTitle(): boolean {
    return this.list.includes('delete-title');
  }
  /** People can ask for a title to be deleted; who may is a right of the person. */
  get deleteRequests(): boolean {
    return this.list.includes('delete-requests');
  }
  on(name: HiddenFeature): boolean {
    return this.list.includes(name);
  }
  /** Waits for the first answer of the server; later calls return at once. */
  async known(): Promise<void> {
    if (!this.ready) await this.refresh();
  }
  refresh(): Promise<void> {
    return (this.#asking ??= this.#ask().finally(() => (this.#asking = undefined)));
  }
  async #ask() {
    try {
      this.set((await v1.system()).features);
    } catch {
      /* offline: keep what we knew */
    }
    this.ready = true;
  }
  set(list: string[]) {
    // The same again is no change: what hangs on it must not ask the server once more.
    if (list.join() !== this.list.join()) this.list = list;
    try {
      sessionStorage.setItem(KEY, JSON.stringify(list));
    } catch {
      /* no storage: fetched again on the next page */
    }
  }
}
export const features = new Features();
