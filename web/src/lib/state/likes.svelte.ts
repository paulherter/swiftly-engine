import { SvelteMap } from 'svelte/reactivity';
import { v1 } from '../api/client';
import { t } from '../i18n';
import { toast } from '../parts/toast';
import { libraryChanged } from './music-library.svelte';

/** What was liked or unliked here, over what the lists brought along: the same song stands in several of them. */
class Likes {
  #now = new SvelteMap<string, boolean>();
  has(x: { id: string; isFavorite: boolean }): boolean {
    return this.#now.get(x.id) ?? x.isFavorite;
  }
  async set(x: { id: string; isFavorite: boolean }, on: boolean): Promise<void> {
    const was = this.has(x);
    this.#now.set(x.id, on);
    try {
      await v1.patchUserData(x.id, { isFavorite: on });
      libraryChanged();
    } catch {
      this.#now.set(x.id, was);
      void toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
}
export const likes = new Likes();
