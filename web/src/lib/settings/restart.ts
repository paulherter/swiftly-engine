import { mount, unmount } from 'svelte';
import { t } from '../i18n';
import { toast } from '../parts/toast';
import Restart from './Restart.svelte';

/** Covers everything until the server is back. `before` = the start time of the one that goes down, `long` = how long that may take (ms). */
export function waitForRestart(before: number, long?: number): Promise<void> {
  return new Promise((resolve) => {
    const cover = mount(Restart, {
      target: document.body,
      props: {
        before,
        long,
        done: () => {
          void unmount(cover);
          toast(t('Wieder da'));
          resolve();
        }
      }
    });
  });
}
