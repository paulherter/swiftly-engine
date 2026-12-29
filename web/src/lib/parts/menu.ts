import { mount, unmount } from 'svelte';
import { stage } from './stage';
import Menu, { type MenuOptions } from './Menu.svelte';

let open: { anchor: HTMLElement; close: (back?: boolean) => void } | null = null;

/** Closes the open menu, if there is one. */
export const closeMenu = () => open?.close();

/**
 * Opens the menu of a button; a second press on the same button closes it. One menu at a time.
 * It is put into the open dialog, if the button stands in one: everything outside a modal dialog is inert.
 */
export function openMenu(anchor: HTMLElement, options: MenuOptions) {
  const again = open?.anchor === anchor;
  open?.close();
  if (again) return;
  const target = stage(anchor);
  const entry = {
    anchor,
    close: (back = false) => {
      if (open !== entry) return;
      open = null;
      anchor.setAttribute('aria-expanded', 'false');
      void unmount(menu);
      if (back && anchor.isConnected) anchor.focus({ preventScroll: true });
    }
  };
  const menu = mount(Menu, { target, props: { ...options, anchor, close: entry.close } });
  open = entry;
  anchor.setAttribute('aria-expanded', 'true');
}
