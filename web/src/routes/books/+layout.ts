// An old address or link leads home while books and audiobooks have no pages here (see `shelvesInBrowser`).
import { redirect } from '@sveltejs/kit';
import { resolve } from '$app/paths';
import { shelvesInBrowser } from '#lib/state/shelves';

export function load() {
  if (!shelvesInBrowser) redirect(307, resolve('/'));
}
