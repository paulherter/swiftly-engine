import { v1 } from '../api/client';
import type { DiscoverDetail, Item, RequestRow } from '../api/types';
import { tmdbOf } from '../issues';
import { cameSince, covers, isHere as here, isPast, missingSeasons, pickRequest, type SeasonPick } from '../requests';
import { events } from '../state/events';
import { recall, remember } from '../state/load';
import { follow, followRequest, isTold, newer, onItsWay } from '../state/request-live';
import { requestsFlag } from '../state/requests.svelte';
import { itemOf, outsideId, readKnown, type Known, type Place } from './outside';

export type Put = { d?: DiscoverDetail; request?: RequestRow | null };
/** What the page tells of its title. `own`: the seasons the library has; null for a title that is not here. `named`: the request a link is about.
 *  `known`: what the page has read of a title that is not here. */
type Open = { place: Place; own: number[] | null; named?: string; known?: Known };

/** What the catalogue knows about the title of a page: what is not here of it, and where its requests stand. For a title of the library it
 *  comes after the page and never holds it up; without the right to ask, or when the catalogue does not answer, there is nothing.
 *  A title that is not here is made of it. */
export class Elsewhere {
  #place = $state.raw<Place | null>(null);
  #own = $state.raw<number[] | null>(null);
  #named = $state('');
  #known = $state.raw<Known | null>(null);
  /** fulfilled while the page is open, but the library does not list them yet: until then they stay among the missing, so the season
   *  somebody looks at does not go from under them */
  #landing = $state.raw<number[]>([]);
  /** the last word on a request whose title has just come: it is said on its page in the library, not before */
  #last: RequestRow[] = [];
  #turn = 0;
  /** what was done on the page: a look that began before knows less */
  #deeds = 0;
  #live: { changed: () => void; stop: () => void } | undefined;
  /** for a title that is not here: one for each of its requests */
  #each = new Map<string, { stop: () => void }>();
  #arrived: () => void;
  #came: (itemId: string, season?: number, request?: string) => void;

  /** `arrived`: something was fulfilled, the page asks the library again. `came`: a title that was not here is, and has this page. */
  constructor(arrived: () => void, came: (itemId: string, season?: number, request?: string) => void) {
    this.#arrived = arrived;
    this.#came = came;
  }
  get known(): Known | null {
    return this.#known;
  }
  readonly missing: SeasonPick[] = $derived(this.#known && this.#place?.kind === 'tv' ? missingSeasons(this.#known.d, this.#own ?? [], this.#landing) : []);

  /** A season that was fulfilled just now and is awaited in the library. */
  lands(season: number): boolean {
    return this.#landing.includes(season);
  }

  /** The request that speaks for the title, or for one season of it. */
  requestOf(season?: number): RequestRow | null {
    const k = this.#known;
    if (!k || !this.#place) return null;
    const r = pickRequest(season === undefined ? k.requests : k.requests.filter((x) => covers(x, season)), this.#place, this.#named);
    return isPast(r, k.d) ? null : r;
  }

  open({ place, own, named = '', known }: Open) {
    const key = outsideId(place);
    if (!this.#place || key !== outsideId(this.#place)) {
      this.close();
      this.#place = place;
      const was = recall<Known>(`elsewhere:${key}`);
      this.#known = was?.kind === 'ready' ? was.data : null;
    }
    // The title has come: its page in the library goes on with what was said here.
    const came = !!own && !this.#own;
    // Before anything is said below: from here on it is followed as a title of the library.
    this.#own = own;
    if (came) {
      this.#quiet();
      for (const r of this.#last.splice(0)) this.put({ request: r }, null);
    }
    this.#named = named;
    this.#landing = this.#landing.filter((n) => !own?.includes(n));
    if (own) return void this.refresh();
    // What was done on the page since is newer than what the page was read with.
    if (known && (!this.#known || known.at >= this.#known.at)) this.#set(known);
    this.#followEach();
  }
  #quiet() {
    this.#live?.stop();
    this.#live = undefined;
    for (const f of this.#each.values()) f.stop();
    this.#each.clear();
  }
  close() {
    this.#quiet();
    this.#turn++;
    this.#landing = [];
    this.#last = [];
    this.#place = null;
    this.#own = null;
    this.#known = null;
  }

  async refresh(): Promise<void> {
    const [place, turn, deeds] = [this.#place, ++this.#turn, this.#deeds];
    if (!place) return;
    if (!requestsFlag.ready) await requestsFlag.refresh();
    const got = requestsFlag.enabled ? await readKnown(place, this.#named).catch(() => undefined) : null;
    if (turn !== this.#turn || got === undefined) return;
    if (deeds !== this.#deeds) return this.refresh();
    // Beside the library what is only half known says nothing.
    const now = got?.bare ? (this.#own ? (got.bare === 'off' ? null : undefined) : got) : got;
    if (now === undefined || (!now && !this.#own)) return;
    const before = this.#known?.requests ?? [];
    if (!this.#own && now) {
      // It has come: until its page is there nothing here changes.
      const r = now.requests.find((x) => here(x.state) && before.some((b) => b.id === x.id && onItsWay(b)));
      const itemId = now.d.itemId ?? r?.itemId;
      if (itemId) return this.#home(itemId, r);
      // Fulfilled, but not in the library yet: what follows the request says so in its own time.
      if (r) now.requests = now.requests.map((x) => (here(x.state) && before.find((b) => b.id === x.id && onItsWay(b))) || x);
    }
    this.#set(now && now.bare && this.#known && !this.#known.bare ? { ...this.#known, requests: now.requests } : now);
    if (!this.#own) return this.#followEach();
    this.#landed(before, now?.requests ?? []);
    if (now && !this.#live) this.#follow(place);
  }
  #set(k: Known | null) {
    this.#known = k;
    if (k && !k.bare && this.#place) remember(`elsewhere:${outsideId(this.#place)}`, { kind: 'ready', data: k });
  }

  /** A request that was fulfilled just now, whole or by one more season: what it is about is awaited in the library, which can take a
   *  moment longer. */
  #landed(before: RequestRow[], now: RequestRow[]) {
    const fresh = now.filter((r) => here(r.state) && before.some((b) => b.id === r.id && (b.state !== r.state || cameSince(b, r).length > 0)));
    if (!fresh.length) return;
    this.#landing = [...new Set([...this.#landing, ...fresh.flatMap((r) => r.seasons).filter((s) => here(s.state) && !this.#own?.includes(s.season)).map((s) => s.season)])];
    this.#arrived();
    this.#live?.changed();
  }

  /** What a deed on the page changed: `was` is the request it was done to, null as `request` takes that one away. */
  put(x: Put, was: RequestRow | null) {
    this.#deeds++;
    const k = this.#known;
    const other = (o?: Place | null) => !!o && (o.kind !== this.#place?.kind || o.tmdbId !== this.#place.tmdbId);
    // An answer about the title somebody has left meanwhile.
    if (!k || other(x.d?.card) || other(x.request ?? was)) return;
    const gone = x.request === undefined ? undefined : (x.request?.id ?? was?.id);
    const requests = gone === undefined ? k.requests : [...(x.request ? [x.request] : []), ...k.requests.filter((r) => r.id !== gone)];
    // Taken away, it no longer stands with the title either, before the server is asked again.
    const d = x.request === null && k.d.request?.id === was?.id ? { ...k.d, request: null } : k.d;
    this.#set({ ...k, requests, d: x.d ?? d, at: Date.now() });
    this.#live?.changed();
    if (!this.#own) this.#followEach();
  }

  #follow(place: Place) {
    this.#live = follow({
      look: async () => {
        await this.refresh();
        if (this.#landing.length) this.#arrived();
      },
      needs: () => (this.#landing.length ? 'soon' : this.#known?.requests.some((r) => onItsWay(r) || (r.state === 'partially_available' && r.seasons.some((s) => s.state === 'processing'))) ? 'news' : 'off'),
      tells: () => !this.#known?.requests.some((r) => !isTold(r.id)),
      told: (r) => {
        if (r.kind !== place.kind || r.tmdbId !== place.tmdbId || !this.#known) return;
        const before = this.#known.requests;
        const was = before.find((x) => x.id === r.id);
        const row = newer(was, r);
        this.put({ request: row }, was ?? null);
        this.#landed(before, [row]);
        // The percent of a download changes nothing about the title.
        if (was?.state !== row.state || row.seasons.some((s) => was.seasons.find((x) => x.season === s.season)?.state !== s.state)) void this.refresh();
      },
      gone: (id) => this.#gone(id)
    });
  }
  /** Taken back or deleted in another window: the page lets go of it at once and reads again what may be asked for now. */
  #gone(id: string) {
    const r = this.#known?.requests.find((x) => x.id === id);
    if (!r) return;
    this.put({ request: null }, r);
    void this.refresh();
  }

  /** On to its page in the library, at what the request was about. */
  #home(itemId: string, r?: RequestRow) {
    if (r) this.#last = [...this.#last.filter((x) => x.id !== r.id), r];
    this.#came(itemId, r?.seasons.find((s) => here(s.state))?.season ?? r?.seasons[0]?.season, r?.id);
  }
  /** A title can come without a request of one's own: somebody else asked for it, or somebody put it there. The first is looked
   *  for; what else the library gets is told, and looked for once when somebody comes back to the page. */
  #await(place: Place) {
    const live = follow({
      look: () => this.refresh(),
      needs: () => {
        const other = !this.requestOf() && this.#known?.d.request;
        return other && other.state !== 'declined' && other.state !== 'failed' ? 'soon' : 'off';
      },
      told: (r) => {
        if (r.kind === place.kind && r.tmdbId === place.tmdbId && !this.#known?.requests.some((x) => x.id === r.id)) void this.refresh();
      }
    });
    const off = events.on('changes', (m) => {
      const kind = place.kind === 'tv' ? 'series' : 'movie';
      if (((m.changes ?? []) as { item?: Item }[]).some(({ item }) => item?.kind === kind && tmdbOf(item.providerIds) === place.tmdbId)) void this.refresh();
    });
    const back = () => void (document.visibilityState === 'visible' && this.refresh());
    document.addEventListener('visibilitychange', back);
    return { changed: live.changed, stop: () => (live.stop(), off(), document.removeEventListener('visibilitychange', back)) };
  }

  /** A title that is not here goes with its requests, from "Wird gesucht" to its page in the library, without a reload. */
  #followEach() {
    const k = this.#known;
    if (!this.#live && this.#place && k && k.bare !== 'loading' && k.bare !== 'away') this.#live = this.#await(this.#place);
    const rows = k?.requests.filter((r) => !isPast(r, k.d)) ?? [];
    for (const [id, f] of this.#each) if (!rows.some((r) => r.id === id)) (f.stop(), this.#each.delete(id));
    for (const { id } of rows.slice(0, 8)) {
      if (this.#each.has(id)) continue;
      const now = () => this.#known?.requests.find((r) => r.id === id) ?? null;
      const f = followRequest({
        id, now, itemId: () => '',
        find: async (r) => r.itemId ?? (this.#place ? await itemOf(this.#place) : ''),
        show: (r, itemId) => {
          const was = now();
          if (itemId && here(r.state)) return this.#home(itemId, r);
          this.put({ request: r }, was);
          if (was?.state !== r.state) void this.refresh();
        },
        gone: () => this.#gone(id)
      });
      this.#each.set(id, f);
    }
  }
}
