import { v1 } from '../api/client';
import { issueRights } from './issues.svelte';

const KEY = 'swiftly.requests';
function stored(): boolean {
  try {
    return sessionStorage.getItem(KEY) === '1';
  } catch {
    return false;
  }
}

const MAY = 'swiftly.requests.may';
function storedMay(): boolean {
  try {
    return sessionStorage.getItem(MAY) !== '0';
  } catch {
    return true;
  }
}

/** Whether requests ("Anfragen") exist on this server: `requestsEnabled` of GET /system (switch on, and searching and requesting can work).
 *  Until the server answered, the last known value from this tab counts, so the tab does not flash in and out. */
class RequestsFlag {
  enabled = $state(stored());
  /** This person may ask: without that the area has nothing for them. Like `enabled`, the last answer counts until the next. */
  #may = $state(storedMay());
  get open(): boolean {
    return this.enabled && this.#may;
  }
  /** The server has said in this tab that there are none. */
  get off(): boolean {
    try {
      return !this.enabled && sessionStorage.getItem(KEY) === '0';
    } catch {
      return this.ready && !this.enabled;
    }
  }
  ready = $state(false);
  /** The engine itself answers, with rows that go on and with the streaming services (a connected Seerr has neither). */
  rows = $state(false);
  async refresh() {
    try {
      const s = await v1.system();
      this.rows = s.features.includes('discover-services') && s.requestsSource !== 'seerr';
      const on = s.requestsEnabled === true;
      // The first time it shares the answer the frame asks for anyway; later it may have changed.
      if (on) {
        await issueRights.load(this.ready);
        this.may(issueRights.request);
      }
      this.set(on);
    } catch {
      /* offline: keep what we knew */
    }
    this.ready = true;
  }
  private may(yes: boolean) {
    this.#may = yes;
    try {
      sessionStorage.setItem(MAY, yes ? '1' : '0');
    } catch {
      /* as below */
    }
  }
  set(on: boolean) {
    this.enabled = on;
    try {
      sessionStorage.setItem(KEY, on ? '1' : '0');
    } catch {
      /* no storage: the flag is fetched again on the next page */
    }
  }
}
export const requestsFlag = new RequestsFlag();
