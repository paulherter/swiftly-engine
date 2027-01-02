import { LANG_KEY } from '../i18n/lang';
import type { UiLanguage } from '../api/me';
import { mine } from './mine.svelte';

/** The texts are chosen when the page starts, so the choice also sits in this browser and the page starts again. */
export async function language(choice: UiLanguage): Promise<void> {
  if (!(await mine.save({ language: choice }))) return;
  try {
    if (choice === 'auto') localStorage.removeItem(LANG_KEY);
    else localStorage.setItem(LANG_KEY, choice);
  } catch {
    /* no storage: the choice still lives on the server */
  }
  location.reload();
}
