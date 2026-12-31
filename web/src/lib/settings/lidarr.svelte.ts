// The one Lidarr of the server, shared by the list of the requests and its own page, with what it answered last. Whether music can be
// asked for hangs on it, for everybody: every change tells the rest of the browser.
import { admin, type LidarrInput, type LidarrProbe, type LidarrView } from '../api/admin';
import { ApiError, numberOf, type ErrorNumber } from '../api/core';
import { errorText } from '../api/error-text';
import { t } from '../i18n';
import { toast } from '../parts/toast';
import { features } from '../state/features.svelte';
import { loading, settle, type Load } from '../state/load';
import { musicFlag } from '../state/music.svelte';
import { firstLists, lidarrBody } from './lidarr-rules';

type Probe = { state: 'wait' | 'ok' | 'bad' | 'later'; at: number; lists: LidarrProbe | null; why?: string; number?: ErrorNumber };
/** The server allows ten tests a minute: a fresh answer is used again. */
const FRESH = 60_000;

class Lidarr {
  /** `null` = none is connected. A server without a music library has no place for one: missing. */
  view = $state<Load<LidarrView | null>>(loading);
  probe = $state<Probe | null>(null);
  #queue = Promise.resolve();

  async load() {
    if (this.view.kind !== 'ready') this.view = loading;
    this.view = await settle(() => admin.lidarr());
  }
  get one(): LidarrView | null {
    return this.view.kind === 'ready' ? this.view.data : null;
  }
  async test(anew = false): Promise<void> {
    const x = this.one;
    const was = this.probe;
    if (!x || was?.state === 'wait' || (!anew && was && was.state !== 'later' && Date.now() - was.at < FRESH)) return;
    const lists = was?.lists ?? null;
    this.probe = { state: 'wait', at: Date.now(), lists };
    try {
      this.probe = { state: 'ok', at: Date.now(), lists: await admin.lidarrTest({ url: x.url }) };
    } catch (e) {
      this.probe = { state: e instanceof ApiError && e.retryAfter > 0 ? 'later' : 'bad', at: Date.now(), lists, why: errorText(e), number: numberOf(e) };
    }
  }

  /** The first save needs profiles and a folder: Lidarr is asked, and its first ones are taken. Answers with what is wrong. */
  async connect(url: string, apiKey: string): Promise<string | void> {
    try {
      const lists = await admin.lidarrTest({ url, apiKey });
      const first = firstLists(lists);
      if (!first) return t('Leg in Lidarr zuerst einen Zielordner an.');
      await this.#save({ url, apiKey, ...first, monitor: 'all', monitorNewItems: 'all', enabled: true });
      this.probe = { state: 'ok', at: Date.now(), lists };
    } catch (e) {
      return e instanceof ApiError && e.status === 404 ? t('Lege unter Mediatheken zuerst einen Musikordner an.') : errorText(e);
    }
  }
  /** Another address or key for the one that is there. */
  async way(url: string, apiKey: string): Promise<string | void> {
    if (!this.one) return;
    try {
      await this.#save({ ...lidarrBody(this.one), url, ...(apiKey ? { apiKey } : {}) });
      void this.test(true);
    } catch (e) {
      return errorText(e);
    }
  }
  /** It shows at once and goes back when the server refuses. */
  set(patch: Partial<LidarrInput>) {
    if (!this.one) return;
    this.view = { kind: 'ready', data: { ...this.one, ...patch, apiKey: this.one.apiKey } };
    this.#queue = this.#queue.then(async () => {
      try {
        const now = await admin.lidarr();
        if (now) await this.#save({ ...lidarrBody(now), ...patch });
      } catch {
        toast(t('Das hat nicht geklappt'), 'warn');
        await this.load();
      }
    });
  }
  async drop(): Promise<boolean> {
    try {
      await admin.lidarrDelete();
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
      return false;
    }
    this.view = { kind: 'ready', data: null };
    this.probe = null;
    void this.#tell();
    return true;
  }
  async #save(b: LidarrInput) {
    this.view = { kind: 'ready', data: await admin.lidarrSave(b) };
    await this.#tell();
  }
  async #tell() {
    await features.refresh();
    await musicFlag.refresh();
  }
}
export const lidarr = new Lidarr();
