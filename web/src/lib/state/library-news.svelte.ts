// What went out of the library while the app is open: heard on `/events` (`changes`), or seen in the answer of a delete.
import { SvelteSet } from 'svelte/reactivity';
import { forget } from './load';

export type Change = { type: string; id?: string; item?: { id: string } };

class LibraryNews {
  #gone = new SvelteSet<string>();
  /** Counts up shortly after something went: a page whose rows depend on it asks the server again. */
  rev = $state(0);
  #soon: ReturnType<typeof setTimeout> | undefined;

  has = (id: string): boolean => this.#gone.has(id);
  /** The titles of a list that are still there. */
  still = <T extends { id: string }>(l: T[]): T[] => (l.some((i) => this.#gone.has(i.id)) ? l.filter((i) => !this.#gone.has(i.id)) : l);

  hear(changes: Change[]) {
    const out: string[] = [];
    for (const c of changes) {
      if (c.type === 'item_removed' && c.id) out.push(c.id);
      // It came back, for instance asked for again.
      else if (c.type === 'item' && c.item) {
        this.#gone.delete(c.item.id);
        const at = out.indexOf(c.item.id);
        if (at >= 0) out.splice(at, 1);
      }
    }
    this.drop(out);
  }
  drop(ids: string[]) {
    const fresh = ids.filter((id) => !this.#gone.has(id));
    if (!fresh.length) return;
    for (const id of fresh) {
      this.#gone.add(id);
      forget(`item:${id}`);
    }
    this.ask();
  }
  /** A folder that goes away names thousands of titles: the pages ask once. */
  ask() {
    clearTimeout(this.#soon);
    this.#soon = setTimeout(() => this.rev++, 300);
  }
}
export const news = new LibraryNews();
