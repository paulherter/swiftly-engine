import { v1 } from '../api/client';
import { ApiError } from '../api/core';
import type { StreamService } from '../api/types';
import { cardOf, longer, type FoundList } from '../discover-rows';
import { recall, remember } from './load';

const KEY = 'requests:found';
type Row = 'trending' | 'popular-movie' | 'popular-tv';
const POPULAR: Row[] = ['popular-movie', 'popular-tv'];
type Kept = { lists: Record<string, FoundList>; services: StreamService[] | null; service: number };
/** A page that did not come is asked for again by itself after this long, then ever later, and not for ever. */
const REST = 5000;
const LONGEST = 60_000;
const TRIES = 10;
/** Pages without a title for this person: so many in a row are asked for before it counts as nothing. */
const EMPTY = 5;
/** Pages read anew at most when somebody comes back; what lay behind them comes again by scrolling. */
const ANEW = 25;

/** What there is to ask for: the rows of the catalogue, the streaming services, and which one is chosen (0: all of them). */
export class Found {
  lists = $state.raw<Record<string, FoundList>>({});
  /** `null`: not known yet */
  services = $state.raw<StreamService[] | null>(null);
  service = $state(0);
  /** The service whose titles stand there: the old ones stay until the new ones are here. */
  shown = $state(0);
  ready = $state(false);
  #own = false;
  /** What is being read, by row: a newer reading takes over from an older one. */
  #reading = new Map<string, object>();
  /** The rows that wait for their next try. */
  #waiting = new Map<string, ReturnType<typeof setTimeout>>();
  #tries = new Map<string, number>();
  /** Scrolled to their end while they were read anew. */
  #wanted = new Set<string>();
  #load = 0;
  #ended = false;

  constructor() {
    const was = recall<Kept>(KEY);
    if (was?.kind !== 'ready') return;
    ({ lists: this.lists, services: this.services } = was.data);
    this.service = this.shown = was.data.service;
    this.ready = true;
  }

  #key = (row: Row, service = this.shown) => (service && row !== 'trending' ? `${row}:${service}` : row);
  list = (row: Row): FoundList | undefined => this.lists[this.#key(row)];
  /** The catalogue did not answer, and nothing of before is there: nothing at all, or nothing of the chosen service. */
  dry = $derived(this.ready && POPULAR.every((r) => !this.list(r)) && (!!this.shown || !this.list('trending')));
  /** The chosen service has nothing this person may see. */
  bare = $derived(this.ready && !!this.shown && !this.dry && POPULAR.every((r) => !this.list(r)?.items.length));
  /** The services narrow the popular rows: without these (an administrator took both away) there is nothing to choose. */
  choice = $derived(POPULAR.some((r) => !this.lists[r] || this.lists[r].items.length > 0) && Object.keys(this.lists).length > 0);

  #put(lists: Record<string, FoundList>) {
    this.lists = { ...this.lists, ...lists };
    this.#keep();
  }
  #keep() {
    remember<Kept>(KEY, { kind: 'ready', data: { lists: this.lists, services: this.services, service: this.service } });
  }

  async #page(row: Row, service: number, from?: FoundList): Promise<FoundList> {
    if (this.#own) {
      const r = await v1.discoverRow(row, { page: from?.next ?? 1, service: service || undefined, edition: from?.edition });
      return { items: (r.items ?? []).map(cardOf).filter((c) => c !== null), next: r.nextPage ?? null, edition: r.edition };
    }
    // A connected Seerr has no rows, only the three lists.
    return { items: await (row === 'trending' ? v1.trending() : v1.popular(row === 'popular-movie' ? 'movie' : 'tv')), next: null };
  }

  /** One reading of a row. An outside service: what does not answer stays as it was and is tried again. */
  async #read(key: string, again: () => Promise<void>, pages: (current: () => boolean) => Promise<void>) {
    const turn = {};
    this.#reading.set(key, turn);
    clearTimeout(this.#waiting.get(key));
    this.#waiting.delete(key);
    const current = () => this.#reading.get(key) === turn;
    try {
      await pages(current);
      if (current()) this.#tries.delete(key);
    } catch (e) {
      if (!current()) return;
      // An administrator took the row away.
      if (e instanceof ApiError && e.code === 'not_found') return this.#put({ [key]: { items: [], next: null } });
      const tries = this.#tries.get(key) ?? 0;
      this.#tries.set(key, tries + 1);
      if (!this.#ended && tries < TRIES) this.#waiting.set(key, setTimeout(() => void again(), Math.min(LONGEST, REST * 2 ** tries)));
    } finally {
      if (current()) this.#reading.delete(key);
    }
  }
  /** A row from its beginning, as far as it was read before: no title keeps a mark of yesterday, and what this person may not see any more goes. */
  async #first(row: Row, service: number): Promise<void> {
    const key = this.#key(row, service);
    await this.#read(key, () => this.#first(row, service), async (current) => {
      const was = this.lists[key];
      let got: FoundList | undefined;
      for (let n = 1; ; n++) {
        const page = await this.#page(row, service, got);
        if (!current()) return;
        got = got ? longer(got, page) : page;
        const before = !!was && n < ANEW && got.next !== null && (was.next === null || got.next < was.next);
        const empty = !got.items.length && n < EMPTY && got.next !== null;
        // The rest of before stays until its own page is here, so nothing jumps.
        this.#put({ [key]: before ? { ...longer(got, was), next: got.next, edition: got.edition } : got });
        if (!before && !empty) return;
      }
    });
    if (!this.#reading.has(key) && !this.#waiting.has(key) && this.#wanted.delete(key)) void this.#on(row, service, key);
  }

  /** `own`: the engine itself answers, with rows that go on and with services. */
  async load(own: boolean): Promise<void> {
    this.#own = own;
    const turn = ++this.#load;
    const chosen = own ? this.service : 0;
    void this.#names();
    await Promise.all([...(['trending', ...POPULAR] as const).map((r) => this.#first(r, 0)), ...(chosen ? POPULAR.map((r) => this.#first(r, chosen)) : [])]);
    if (turn === this.#load) this.ready = true;
  }
  async #names() {
    if (this.#own) {
      const l = await v1.discoverServices().catch(() => null);
      this.services = l ?? this.services ?? [];
    } else this.services = [];
    if (this.service && !this.services.some((s) => s.id === this.service)) this.service = this.shown = 0;
    this.#keep();
  }

  async pick(service: number): Promise<void> {
    this.service = service;
    if (POPULAR.every((r) => this.lists[this.#key(r, service)])) this.shown = service;
    await Promise.all(POPULAR.map((r) => this.#first(r, service)));
    if (this.service === service) this.shown = service;
  }

  /** The row was scrolled near its end. */
  async more(row: Row): Promise<void> {
    const [service, key] = [this.shown, this.#key(row)];
    if (this.#reading.has(key) || this.#waiting.has(key)) return void this.#wanted.add(key);
    this.#wanted.delete(key);
    await this.#on(row, service, key);
  }
  async #on(row: Row, service: number, key: string): Promise<void> {
    if (!this.lists[key]?.next) return;
    await this.#read(key, () => this.#on(row, service, key), async (current) => {
      for (let n = 1; n <= EMPTY; n++) {
        const was = this.lists[key];
        if (!was.next) return;
        const page = await this.#page(row, service, was);
        if (!current()) return;
        const now = longer(was, page);
        this.#put({ [key]: now });
        if (now.items.length > was.items.length) return;
      }
    });
  }
  /** The page is left: nothing is tried again. */
  stop(): void {
    this.#ended = true;
    this.#waiting.forEach((t) => clearTimeout(t));
    this.#waiting.clear();
  }
}
