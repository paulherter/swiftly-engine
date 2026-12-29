import { v1 } from '../api/client';
import type { Item } from '../api/types';

/** The titles under "Merkliste" in the side bar. A failed refresh keeps what is shown. */
class Bookmarks {
  items = $state<Item[]>([]);
  async refresh() {
    try {
      this.items = (await v1.items({ favorite: true, kind: 'movie,series', recursive: true, limit: 6 })).items;
    } catch {
      /* offline: the old list stays */
    }
  }
}
export const bookmarks = new Bookmarks();
