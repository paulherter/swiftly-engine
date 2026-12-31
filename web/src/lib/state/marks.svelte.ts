import { v1 } from '../api/client';
import type { Item, UserData, UserDataPatch } from '../api/types';
import { bookmarks } from './bookmarks.svelte';
import { reload } from './reload';

/** What this person changed on a title since the page was loaded: every tile of it shows it at once, wherever it stands. */
class Marks {
  #now = $state<Record<string, UserData>>({});
  /** counts the changes: a page whose rows depend on them asks the server again */
  rev = $state(0);

  /** The freshest state of a title: what the page brought, or what was changed since. */
  of = (item: Pick<Item, 'id' | 'userData'>): UserData | undefined => this.#now[item.id] ?? item.userData;
  /** A page that just loaded a title knows better than an older change. */
  drop(id: string) {
    delete this.#now[id];
  }
  async set(id: string, patch: UserDataPatch): Promise<UserData> {
    const next = await v1.patchUserData(id, patch);
    this.#now[id] = next;
    this.rev++;
    if (patch.isFavorite !== undefined) void bookmarks.refresh();
    return next;
  }
}
export const marks = new Marks();
reload.now = (id) => marks.of({ id });
