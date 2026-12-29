import { v1 } from '../api/client';
import type { MusicRights, MusicSummary } from '../api/music';
import { features } from './features.svelte';

let inFlight: Promise<MusicSummary> | undefined;

const KEY = 'swiftly.music';
function stored(): { available: boolean; wish: boolean } {
  try {
    const [a, w] = (sessionStorage.getItem(KEY) ?? '').split(':');
    return { available: a === '1', wish: w === '1' };
  } catch {
    return { available: false, wish: false };
  }
}

/** Whether this person sees music (`GET /music`: `available`) and may open the music part of Anfragen (a music request right of any kind).
 *  Only the requests need a connected service (`features.music`), one's own library never does.
 *  Until the server answered, the last known value from this tab counts, so the nav entry does not flash in and out. */
class MusicFlag {
  #available = $state(stored().available);
  #wish = $state(stored().wish);
  get available(): boolean {
    return this.#available;
  }
  /** The person may use the music pages of the browser. */
  get pages(): boolean {
    return features.musicPages && this.#available;
  }
  /** the person has a music request right: request, view or manage */
  get wish(): boolean {
    return features.music && this.#wish;
  }
  rights = $state<MusicRights | null>(null);
  ready = $state(false);
  /** GET /music, shared while one is on its way: the top bar and the music page ask at the same time. */
  summary(): Promise<MusicSummary> {
    inFlight ??= v1.musicSummary().finally(() => (inFlight = undefined));
    return inFlight;
  }
  async refresh() {
    await features.known();
    try {
      const s = await this.summary();
      this.#available = s.available === true;
      if (this.#available && features.music) {
        try {
          this.rights = await v1.musicRights();
          this.#wish = this.rights.request || this.rights.view || this.rights.manage;
        } catch {
          // 404: nobody brings music on this server any more
          this.rights = null;
          this.#wish = false;
        }
      } else {
        this.rights = null;
        this.#wish = false;
      }
      try {
        sessionStorage.setItem(KEY, `${this.#available ? 1 : 0}:${this.#wish ? 1 : 0}`);
      } catch {
        /* no storage: fetched again on the next page */
      }
    } catch {
      /* offline or signed out: keep what we knew */
    }
    this.ready = true;
  }
}
export const musicFlag = new MusicFlag();
