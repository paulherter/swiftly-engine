import { mount, unmount } from 'svelte';
import { t } from '../i18n';
import { stage } from './stage';
import LinkSheet from './LinkSheet.svelte';
import { toast } from './toast';

/** The device's own share window on a phone, else the link into the clipboard. Without https a browser refuses both: then the link stands there to copy. */
export async function share(title: string, url = location.href) {
  if (navigator.share && matchMedia('(max-width: 759px)').matches) {
    try {
      return void (await navigator.share({ title, url }));
    } catch (e) {
      if ((e as Error).name === 'AbortError') return;
    }
  }
  try {
    await navigator.clipboard.writeText(url);
    toast(t('Link kopiert'), 'link');
  } catch {
    const sheet = mount(LinkSheet, { target: stage(), props: { url, close: () => void unmount(sheet) } });
  }
}
