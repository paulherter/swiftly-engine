// The Radarr and Sonarr connections, shared by the list, a connection's page and the rules, with what each answered last.
import { admin, type ArrInput, type ArrProbe, type ArrService } from '../api/admin';
import { ApiError, numberOf, type ErrorNumber } from '../api/core';
import { errorText } from '../api/error-text';
import { t } from '../i18n';
import { toast } from '../parts/toast';
import { loading, settle, type Load } from '../state/load';
import { bodyOf } from './arr-rules';

type Probe = { state: 'wait' | 'ok' | 'bad' | 'later'; at: number; lists: ArrProbe | null; /** what is wrong, in the words of the server */ why?: string; number?: ErrorNumber };
/** The server allows ten tests a minute: a fresh answer is used again. */
const FRESH = 60_000;

class Arr {
  view = $state<Load<ArrService[]>>(loading);
  probes = $state<Record<string, Probe>>({});

  async load() {
    if (this.view.kind !== 'ready') this.view = loading;
    this.view = await settle(() => admin.arr());
  }
  get all(): ArrService[] {
    return this.view.kind === 'ready' ? this.view.data : [];
  }

  async test(id: string, anew = false): Promise<void> {
    const was = this.probes[id];
    if (was?.state === 'wait' || (!anew && was && was.state !== 'later' && Date.now() - was.at < FRESH)) return;
    const lists = was?.lists ?? null;
    this.probes[id] = { state: 'wait', at: Date.now(), lists };
    try {
      this.probes[id] = { state: 'ok', at: Date.now(), lists: await admin.arrTestSaved(id) };
    } catch (e) {
      // Too many tests in a short time says nothing about the connection.
      this.probes[id] = { state: e instanceof ApiError && e.retryAfter > 0 ? 'later' : 'bad', at: Date.now(), lists, why: errorText(e), number: numberOf(e) };
    }
  }

  put(x: ArrService) {
    if (this.view.kind !== 'ready') return;
    const has = this.view.data.some((s) => s.id === x.id);
    this.view = { kind: 'ready', data: has ? this.view.data.map((s) => (s.id === x.id ? x : s)) : [...this.view.data, x] };
  }
  /** It shows at once and goes back when the server refuses. Changes go out one after the other, so an old answer never covers a newer one. */
  set(x: ArrService, patch: Partial<ArrInput>): Promise<void> {
    this.put({ ...x, ...patch } as ArrService);
    this.open++;
    return (this.queue = this.queue.then(() => this.send(x.id, patch)));
  }
  private queue = Promise.resolve();
  private open = 0;
  private async send(id: string, patch: Partial<ArrInput>) {
    let fail = false;
    try {
      // The whole connection is sent: this page may be days old, so what the server has by now goes along.
      const now = (await admin.arr()).find((s) => s.id === id);
      if (!now) throw new Error('no such connection');
      await admin.arrUpdate(id, bodyOf(now, patch));
    } catch {
      fail = true;
      toast(t('Das hat nicht geklappt'), 'warn');
    }
    // What the server has now counts: a new default takes it from another one, a refused change goes back.
    if (--this.open === 0 || fail) await this.load();
  }
  forget(id: string) {
    delete this.probes[id];
    if (this.view.kind === 'ready') this.view = { kind: 'ready', data: this.view.data.filter((s) => s.id !== id) };
  }
}
export const arr = new Arr();
