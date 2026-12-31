import { v1 } from '../api/client';

const KEY = 'swiftly.requests';
function stored(): boolean {
  try {
    return sessionStorage.getItem(KEY) === '1';
  } catch {
    return false;
  }
}

/** Whether requests ("Anfragen") exist on this server: `requestsEnabled` of GET /system (switch on, and searching and requesting can work).
 *  Until the server answered, the last known value from this tab counts, so the tab does not flash in and out. */
class RequestsFlag {
  enabled = $state(stored());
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
      this.set(s.requestsEnabled === true);
    } catch {
      /* offline: keep what we knew */
    }
    this.ready = true;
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
