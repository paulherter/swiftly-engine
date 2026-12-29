// The own settings (/me/settings), shared by the list and the person's pages: a change shows at once, is saved alone,
// and goes back when the server refuses it.
import { meApi, type MySettings, type MySettingsPatch } from '../api/me';
import { t } from '../i18n';
import { toast } from '../parts/toast';
import { loading, settle, type Load } from '../state/load';

class Mine {
  view = $state<Load<MySettings>>(loading);
  get data(): MySettings | null {
    return this.view.kind === 'ready' ? this.view.data : null;
  }
  async load() {
    const next = await settle(() => meApi.settings());
    // A failed second look never takes away what is there.
    if (next.kind === 'ready' || this.view.kind !== 'ready') this.view = next;
  }
  async again() {
    this.view = loading;
    await this.load();
  }
  /** true = the server has it. */
  async save(p: MySettingsPatch): Promise<boolean> {
    const was = this.data;
    if (!was) return false;
    this.view = { kind: 'ready', data: { ...was, ...p } };
    // Only what was sent is taken from the answer: another change may be on its way at the same time.
    const take = (from: MySettings) => {
      const part = Object.fromEntries((Object.keys(p) as (keyof MySettingsPatch)[]).map((k) => [k, from[k]]));
      if (this.data) this.view = { kind: 'ready', data: { ...this.data, ...part } };
    };
    try {
      take(await meApi.saveSettings(p));
      return true;
    } catch {
      take(was);
      toast(t('Das hat nicht geklappt'), 'warn');
      return false;
    }
  }
}
export const mine = new Mine();
