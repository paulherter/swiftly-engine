import { mount, unmount } from 'svelte';
import { stage } from './stage';
import Ask from './Ask.svelte';

/** A yes or no question in a sheet. `warn` (the default) colours the answer that takes something away. */
export function ask(title: string, ok: string, { text, warn = true }: { text?: string; warn?: boolean } = {}): Promise<boolean> {
  const back = document.activeElement as HTMLElement | null;
  return new Promise((resolve) => {
    let over = false;
    const sheet = mount(Ask, {
      target: stage(),
      props: {
        title,
        text,
        ok,
        warn,
        done: (yes: boolean) => {
          if (over) return;
          over = true;
          void unmount(sheet);
          if (back?.isConnected) back.focus({ preventScroll: true });
          resolve(yes);
        }
      }
    });
  });
}
