import { mount, unmount } from 'svelte';
import { t } from './i18n';
import LinkSheet from './parts/LinkSheet.svelte';
import { toast } from './parts/toast';

/** Puts an address into the clipboard. Without https a browser refuses: then it stands there to copy. */
export async function copyAddress(url: string) {
  try {
    await navigator.clipboard.writeText(url);
    toast(t('Kopiert'), 'copy');
  } catch {
    const sheet = mount(LinkSheet, { target: document.body, props: { url, close: () => void unmount(sheet) } });
  }
}
