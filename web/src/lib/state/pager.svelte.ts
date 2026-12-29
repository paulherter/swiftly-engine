import type { MusicPage } from '../api/music';
import { loading, settle, type Load } from './load';

/** A list that loads page by page (the music lists: `{items, total, nextCursor}`). One state for the first page, one for "more". */
export class Pager<T extends { id: string }> {
  items = $state<T[]>([]);
  total = $state(0);
  sorts = $state<{ id: string; label: string }[]>([]);
  sort = $state('');
  view = $state<Load<null>>(loading);
  tail = $state<'idle' | 'busy' | 'failed'>('idle');
  private cursor: string | undefined;
  private run = 0;
  constructor(private fetch: (cursor?: string) => Promise<MusicPage<T>>) {}

  async load(): Promise<void> {
    const mine = ++this.run;
    this.view = loading;
    this.cursor = undefined;
    const r = await settle(() => this.fetch(), (p) => p.items.length === 0);
    if (mine !== this.run) return;
    if (r.kind === 'ready') {
      this.items = r.data.items;
      this.total = r.data.total;
      this.sorts = r.data.sorts;
      this.sort = r.data.sort;
      this.cursor = r.data.nextCursor;
      this.view = { kind: 'ready', data: null };
    } else this.view = r.kind === 'empty' ? { kind: 'empty' } : r;
  }

  get more(): boolean {
    return this.cursor !== undefined;
  }

  async loadMore(): Promise<void> {
    if (!this.cursor || this.tail === 'busy') return;
    const mine = this.run;
    this.tail = 'busy';
    try {
      const p = await this.fetch(this.cursor);
      if (mine !== this.run) return;
      // The cursor is a place in the list: what came in above since then pushes rows already shown onto the next page.
      const had = new Set(this.items.map((x) => x.id));
      this.items = [...this.items, ...p.items.filter((x) => !had.has(x.id))];
      this.cursor = p.nextCursor;
      this.tail = 'idle';
    } catch (e) {
      if (mine === this.run) this.tail = 'failed';
    }
  }
}
