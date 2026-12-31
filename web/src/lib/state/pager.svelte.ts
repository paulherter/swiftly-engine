import type { MusicPage } from '../api/music';
import { keepShown, loading, recall, remember, settle, type Load } from './load';
import { renewed, settled, type Rows } from './renewed';

type Kept<T> = Omit<MusicPage<T>, 'nextCursor'> & { next: string | undefined };

/** A list that loads page by page (the music lists: `{items, total, nextCursor}`). One state for the first page, one for "more".
 *  `key`: which list it is. Opened again it stands there as far as it was read, and is renewed behind. */
export class Pager<T extends { id: string }> {
  items = $state.raw<T[]>([]);
  total = $state(0);
  sorts = $state<{ id: string; label: string }[]>([]);
  sort = $state('');
  view = $state<Load<null>>(loading);
  tail = $state<'idle' | 'busy' | 'failed'>('idle');
  private cursor: string | undefined;
  private run = 0;
  /** Under way: the list is asked for anew. More of it waits for that. */
  private anew: Promise<unknown> | undefined;
  constructor(
    private fetch: (cursor?: string) => Promise<MusicPage<T>>,
    private key = ''
  ) {}

  async load(): Promise<void> {
    const mine = ++this.run;
    this.tail = 'idle';
    this.anew = undefined;
    const known = this.key ? recall<Kept<T>>(`list:${this.key}`) : undefined;
    if (known?.kind === 'ready') this.#put(known.data);
    else {
      this.cursor = undefined;
      this.view = known?.kind === 'empty' ? known : loading;
    }
    let behind: (() => Promise<Rows<T>>) | undefined;
    const asked = settle<Kept<T>>(
      async () => {
        const old = known?.kind === 'ready' ? known.data : { items: [], total: -1, next: undefined };
        const { first, rest, ...rows } = await renewed<T, MusicPage<T>>(old, this.fetch);
        behind = rest;
        return { ...rows, sort: first.sort, sorts: first.sorts };
      },
      (p) => p.items.length === 0
    );
    this.anew = known?.kind === 'ready' ? asked : undefined;
    const r = await asked;
    if (mine !== this.run) return;
    this.anew = undefined;
    if (this.key) remember(`list:${this.key}`, r);
    if (r.kind === 'ready') {
      this.#put(r.data);
      if (behind) void this.#settle(mine, r.data, behind);
      return;
    }
    this.view = keepShown<null>(this.view, r);
    if (this.view.kind !== 'ready') [this.items, this.total, this.cursor] = [[], 0, undefined];
  }
  /** The rest of a list whose beginning is the same, read again: only what is different shows. */
  async #settle(mine: number, was: Kept<T>, read: () => Promise<Rows<T>>): Promise<void> {
    const fresh = await read().catch(() => undefined);
    if (!fresh || mine !== this.run) return;
    const d = settled({ items: this.items, total: this.total, next: this.cursor }, was.items, fresh);
    if (!d) return;
    // The same list opened once more since may have been read further than this one.
    const known = this.key ? recall<Kept<T>>(`list:${this.key}`) : undefined;
    const ours = known?.kind === 'ready' && known.data.items === this.items;
    this.#put({ ...was, ...d });
    if (ours) remember(`list:${this.key}`, { kind: 'ready', data: { ...was, ...d } });
  }
  #put(d: Kept<T>): void {
    this.items = d.items;
    this.total = d.total;
    this.sorts = d.sorts;
    this.sort = d.sort;
    this.cursor = d.next;
    if (this.view.kind !== 'ready') this.view = { kind: 'ready', data: null };
  }

  get more(): boolean {
    return this.cursor !== undefined;
  }

  async loadMore(): Promise<void> {
    if (!this.cursor || this.tail === 'busy') return;
    const mine = this.run;
    this.tail = 'busy';
    try {
      await this.anew;
      if (mine !== this.run) return;
      if (!this.cursor) return void (this.tail = 'idle');
      const p = await this.fetch(this.cursor);
      if (mine !== this.run) return;
      // The cursor is a place in the list: what came in above since then pushes rows already shown onto the next page.
      const had = new Set(this.items.map((x) => x.id));
      this.items = [...this.items, ...p.items.filter((x) => !had.has(x.id))];
      this.cursor = p.nextCursor;
      this.tail = 'idle';
      if (this.key) remember(`list:${this.key}`, { kind: 'ready', data: { items: this.items, total: this.total, sort: this.sort, sorts: this.sorts, next: this.cursor } });
    } catch (e) {
      if (mine === this.run) this.tail = 'failed';
    }
  }
}
