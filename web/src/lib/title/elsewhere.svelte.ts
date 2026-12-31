import { v1 } from '../api/client';
import type { DiscoverDetail, RequestRights, RequestRow } from '../api/types';
import { covers, missingSeasons, pickRequest, type SeasonPick } from '../requests';
import { recall, remember } from '../state/load';
import { follow, isTold, newer, onItsWay } from '../state/request-live';
import { requestsFlag } from '../state/requests.svelte';

type Known = { d: DiscoverDetail; rights: RequestRights; requests: RequestRow[] };

/** What the catalogue knows about a series of the library: the seasons that are not here, and where their requests stand.
 *  It comes after the page and never holds it up; without the right to ask, or when the catalogue does not answer, there is nothing. */
export class Elsewhere {
  #tmdbId = $state(0);
  #own = $state.raw<number[]>([]);
  #known = $state.raw<Known | null>(null);
  /** fulfilled while the page is open, but the library does not list them yet */
  #landing: number[] = [];
  #turn = 0;
  #live: ReturnType<typeof follow> | undefined;
  #arrived: () => void;

  /** `arrived`: something was fulfilled, the page asks the library again. */
  constructor(arrived: () => void) {
    this.#arrived = arrived;
  }
  get known(): Known | null {
    return this.#known;
  }
  readonly missing: SeasonPick[] = $derived(this.#known ? missingSeasons(this.#known.d, this.#own) : []);

  /** The request that speaks for one season. */
  requestOf(season: number): RequestRow | null {
    const k = this.#known;
    return k ? pickRequest(k.requests.filter((r) => covers(r, season)), { kind: 'tv', tmdbId: this.#tmdbId }) : null;
  }

  /** `own`: the seasons the library has. Zero as `tmdbId`: no series, or one without a number. */
  open(tmdbId: number, own: number[]) {
    this.#own = own;
    this.#landing = this.#landing.filter((n) => !own.includes(n));
    if (tmdbId !== this.#tmdbId) {
      this.close();
      this.#tmdbId = tmdbId;
      const was = recall<Known>(`elsewhere:${tmdbId}`);
      this.#known = was?.kind === 'ready' ? was.data : null;
    }
    if (tmdbId) void this.refresh();
  }
  close() {
    this.#live?.stop();
    this.#live = undefined;
    this.#turn++;
    this.#landing = [];
    this.#tmdbId = 0;
    this.#known = null;
  }

  async refresh() {
    const [id, turn] = [this.#tmdbId, ++this.#turn];
    const got = await this.#read(id).catch(() => undefined);
    if (turn !== this.#turn || got === undefined) return;
    const before = this.#known?.requests ?? [];
    this.#set(got);
    this.#landed(before, got?.requests ?? []);
    if (got && !this.#live) this.#follow(id);
  }
  async #read(id: number): Promise<Known | null> {
    if (!requestsFlag.ready) await requestsFlag.refresh();
    if (!requestsFlag.enabled) return null;
    const rights = await v1.rights();
    if (!rights.request) return null;
    const [d, all] = await Promise.all([v1.discoverDetail('tv', id), v1.requests(false)]);
    const requests = all.filter((r) => r.kind === 'tv' && r.tmdbId === id);
    // The list is cut at the newest ones.
    const named = d.request?.id;
    const old = named && !requests.some((r) => r.id === named) ? await v1.oneRequest(named).catch(() => null) : null;
    return { d, rights, requests: old ? [...requests, old] : requests };
  }
  #set(k: Known | null) {
    this.#known = k;
    if (k) remember(`elsewhere:${this.#tmdbId}`, { kind: 'ready', data: k });
  }

  /** A request that was fulfilled just now: its seasons are awaited in the library, which can take a moment longer. */
  #landed(before: RequestRow[], now: RequestRow[]) {
    const here = (state: string) => state === 'available' || state === 'partially_available';
    const fresh = now.filter((r) => here(r.state) && before.some((b) => b.id === r.id && b.state !== r.state));
    if (!fresh.length) return;
    this.#landing = [...new Set([...this.#landing, ...fresh.flatMap((r) => r.seasons).filter((s) => here(s.state) && !this.#own.includes(s.season)).map((s) => s.season)])];
    this.#arrived();
    this.#live?.changed();
  }

  /** What a deed on the page changed: `was` is the request it was done to, null as `request` takes that one away. */
  put(x: { d?: DiscoverDetail; request?: RequestRow | null }, was: RequestRow | null) {
    const k = this.#known;
    if (!k || (x.d && x.d.card.tmdbId !== this.#tmdbId)) return;
    const gone = x.request === undefined ? undefined : (x.request?.id ?? was?.id);
    const requests = gone === undefined ? k.requests : [...(x.request ? [x.request] : []), ...k.requests.filter((r) => r.id !== gone)];
    this.#set({ ...k, requests, d: x.d ?? k.d });
    this.#live?.changed();
  }

  #follow(id: number) {
    this.#live = follow({
      look: async () => {
        await this.refresh();
        if (this.#landing.length) this.#arrived();
      },
      needs: () => (this.#landing.length ? 'soon' : this.#known?.requests.some(onItsWay) ? 'news' : 'off'),
      tells: () => !this.#known?.requests.some((r) => !isTold(r.id)),
      told: (r) => {
        if (r.kind !== 'tv' || r.tmdbId !== id || !this.#known) return;
        const before = this.#known.requests;
        const was = before.find((x) => x.id === r.id);
        const row = newer(was, r);
        this.put({ request: row }, was ?? null);
        this.#landed(before, [row]);
        // The percent of a download changes nothing about the seasons.
        if (was?.state !== row.state || row.seasons.some((s) => was.seasons.find((x) => x.season === s.season)?.state !== s.state)) void this.refresh();
      }
    });
  }
}
