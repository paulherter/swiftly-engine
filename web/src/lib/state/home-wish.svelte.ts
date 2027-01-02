import { v1 } from '../api/client';
import { call } from '../api/core';
import { meApi, type MySettings } from '../api/me';
import type { Home, RequestRow } from '../api/types';
import { manyPeople } from '../request-cards';
import { askedAhead, attention, arrivals, closing, landing, underWay, type WishBlock } from '../home-wish';
import { t } from '../i18n';
import { toast } from '../parts/toast';
import { issueRights } from './issues.svelte';
import { follow, isTold, newer } from './request-live';
import { reload } from './reload';
import { requestsFlag } from './requests.svelte';
import { session } from './session.svelte';

/** So long the start page waits for the requests. What comes later shows the next time: nothing pushes the rows down. */
const BUDGET = 1500;

/** The requests on the start page. It keeps what it knew, so the page is just there when it is opened again. */
class HomeWish {
  #block = $state.raw<WishBlock | null>(null);
  #late: WishBlock | null = null;
  #who = $state.raw('');
  /** may let requests through */
  #manages = false;
  #live: ReturnType<typeof follow> | undefined;
  #now = $state(Date.now());
  constructor() {
    // Loaded anew: it stands with the rows of the start page, or it would push them down.
    const [was] = reload.keeps('home-wish', 1, () => (this.#block ? [[this.#who, this.#block]] : []));
    if (was) [this.#who, this.#block] = was as [string, WishBlock];
  }

  arrivals = $derived(this.#block ? arrivals({ ...this.#block, rows: this.#block.rows.filter((r) => !r.userId || r.userId === this.#who) }, this.#now) : []);
  rail = $derived(this.#block ? askedAhead(this.#block.rows, this.#now) : []);
  /** Somebody else asked for some of it: then the cards say who. */
  others = $derived(manyPeople(this.rail.flatMap((c) => c.requests), this.#who));
  attention = $derived(this.#block ? attention(this.#block) : null);
  /** Where the line of a manager leads: to the requests, or to the problems when only those wait. */
  leads = $derived(this.#block && !this.#block.waiting ? ('issues' as const) : ('requests' as const));

  /** Asks beside the start page instead of after it. Whether the answers are wanted, `load` hears from that page. */
  ahead(): void {
    this.#early = undefined;
    if (requestsFlag.off) return;
    this.#early = { rows: v1.requests(true), mine: meApi.settings(), problems: this.#problems() };
    // Nobody may be waiting for them in the end.
    for (const p of Object.values(this.#early)) p.catch(() => {});
  }
  #early: { rows: Promise<RequestRow[]>; mine: Promise<MySettings>; problems: Promise<number> } | undefined;

  /** Asks along with the start page, whose answer says whether there are requests at all. */
  async load(asked: Home['requests']): Promise<void> {
    const who = session.user?.id ?? '';
    const early = this.#early;
    this.#early = undefined;
    if (!asked?.canRequest && asked?.pendingAll === undefined) {
      this.#block = this.#late = null;
      return;
    }
    if (who !== this.#who) this.#block = this.#late = null;
    this.#who = who;
    if (this.#late) this.#block = this.#late;
    this.#late = null;
    this.#manages = asked.pendingAll !== undefined;
    let over = false;
    const was = this.#block;
    const run = Promise.all([
      this.#rows(early?.rows).catch(() => was?.rows ?? []),
      this.#seen(early?.mine).catch(() => null),
      (early?.problems ?? this.#problems()).catch(() => was?.problems ?? 0)
    ]).then(([rows, seen, problems]) => {
      // Without the list of closed ones no card shows: one that was closed must not come back.
      const known = seen ?? was;
      const block = { rows: known ? rows : rows.filter((r) => r.state !== 'available'), closed: known?.closed ?? [], since: known?.since ?? 0, waiting: asked.pendingAll ?? 0, problems };
      if (who !== this.#who) return;
      if (over) this.#late = block;
      else this.#set(block);
    });
    await Promise.race([run, new Promise((ok) => setTimeout(ok, BUDGET))]);
    over = true;
    this.#live?.changed();
  }
  /** One's own, and for who lets requests through everybody's: of their own none is lost among those of many others. */
  async #rows(own = v1.requests(true)): Promise<RequestRow[]> {
    const [mine, all] = await Promise.all([own, this.#manages ? v1.requests(false).catch(() => []) : []]);
    return [...new Map([...all, ...mine].map((r) => [r.id, r])).values()];
  }
  /** What this person closed, and since when arrivals are news to them: the first look sets it. */
  async #seen(mine = meApi.settings()): Promise<Pick<WishBlock, 'closed' | 'since'>> {
    let s = await mine;
    if (!s.arrivalsSince) s = await meApi.saveSettings({ arrivalsSince: true });
    return { closed: s.arrivalsClosed ?? [], since: s.arrivalsSince ?? Date.now() };
  }
  async #problems(): Promise<number> {
    await issueRights.load();
    if (!issueRights.access.manage) return 0;
    return (await call<{ open: number }>('GET', '/requests/issues/count')).open;
  }
  #set(b: WishBlock) {
    this.#now = Date.now();
    this.#block = b;
  }

  /** Follows the requests while the start page is open. */
  watch(): () => void {
    const rows = () => this.#block?.rows ?? [];
    const live = follow({
      look: async () => {
        const l = await this.#rows();
        // The whole list: what was taken back elsewhere goes.
        if (this.#block) this.#set({ ...this.#block, rows: l.map((r) => newer(this.#block?.rows.find((x) => x.id === r.id), r)) });
        await this.#count();
      },
      needs: () => (rows().some((r) => landing(r, Date.now())) ? 'soon' : rows().some((r) => underWay([r], Date.now()).length) ? 'news' : 'off'),
      told: (r) => {
        if (this.#manages || r.userId === this.#who) this.#take([r]);
        if (r.state !== 'processing') void this.#count().catch(() => {});
      },
      gone: (id) => {
        if (this.#block && rows().some((r) => r.id === id)) this.#set({ ...this.#block, rows: rows().filter((r) => r.id !== id) });
        void this.#count().catch(() => {});
      },
      tells: () => rows().every((r) => isTold(r.id))
    });
    this.#live = live;
    return () => {
      live.stop();
      if (this.#live === live) this.#live = undefined;
    };
  }
  #take(l: RequestRow[]) {
    if (!this.#block) return;
    const m = new Map(this.#block.rows.map((r) => [r.id, r]));
    for (const r of l) m.set(r.id, newer(m.get(r.id), r));
    this.#set({ ...this.#block, rows: [...m.values()] });
  }
  async #count() {
    if (!this.#manages) return;
    const n = (await v1.waiting()).length;
    if (this.#block) this.#set({ ...this.#block, waiting: n });
  }

  /** Puts an arrival away, for good and on every device. */
  async close(id: string) {
    const was = this.#block;
    if (!was) return;
    const closed = closing(was.closed, id);
    this.#set({ ...was, closed });
    try {
      await meApi.saveSettings({ arrivalsClosed: closed });
    } catch {
      if (this.#block) this.#set({ ...this.#block, closed: was.closed });
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
}
export const homeWish = new HomeWish();
