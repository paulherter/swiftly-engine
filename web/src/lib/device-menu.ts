// "Abspielen auf …": the devices of this person that are reachable now.
import { remoteApi } from './api/remote';
import { t } from './i18n';
import { openMenu } from './parts/menu';
import type { MenuRow } from './parts/Menu.svelte';
import { toast } from './parts/toast';
import { deviceSign } from './remote-rules';
import { remote } from './state/remote.svelte';

/** What to play there: asked for when a device was picked. */
export type ToPlay = { id: string; startMs: number; file?: string };

/** `here`: something plays in this browser; its row stands ticked at the top. `more`: other ways to another screen. `sent`: the device has it. */
export function deviceMenu(anchor: HTMLElement, what: () => ToPlay | undefined | Promise<ToPlay | undefined>, { here = false, more = [], sent }: { here?: boolean; more?: MenuRow[]; sent?: () => void } = {}) {
  const rows: MenuRow[] = remote.targets.map((d) => ({
    n: deviceSign(d),
    label: d.deviceName,
    dev: d.app,
    pick: async () => {
      try {
        const w = await what();
        if (!w) return toast(t('Dazu gibt es keine Datei.'), 'warn');
        if ((await remoteApi.play(d.id, w.id, w.startMs, w.file)).delivered < 1) throw new Error('not delivered');
        toast(t('Läuft auf {name}', { name: d.deviceName }), deviceSign(d));
        sent?.();
      } catch {
        toast(t('{name} antwortet nicht', { name: d.deviceName }), 'warn');
      }
    }
  }));
  openMenu(anchor, { title: t('Abspielen auf'), rows: [...(here ? [{ label: t('Dieser Browser'), on: true }] : []), ...rows, ...more] });
}
