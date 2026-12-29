import { v1 } from '../api/client';
import type { LiveInfo } from '../api/livetv';

const KEY = 'swiftly.livetv';
function stored(): boolean {
  try {
    return sessionStorage.getItem(KEY) === '1';
  } catch {
    return false;
  }
}

/** Whether Live TV is set up on this server AND this person may use it (`GET /livetv`: `enabled`).
 *  Until the server answered, the last known value from this tab counts, so the nav entry does not flash in and out. */
class LiveFlag {
  enabled = $state(stored());
  ready = $state(false);
  async refresh() {
    try {
      const i: LiveInfo = await v1.liveInfo();
      this.set(i.enabled === true);
    } catch {
      /* offline or signed out: keep what we knew */
    }
    this.ready = true;
  }
  set(enabled: boolean) {
    this.enabled = enabled;
    try {
      sessionStorage.setItem(KEY, enabled ? '1' : '0');
    } catch {
      /* no storage: fetched again on the next page */
    }
  }
}
export const liveFlag = new LiveFlag();
