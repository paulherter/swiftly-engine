import { untrack } from 'svelte';
import { v1 } from '../api/client';
import type { MusicRequest, OutAlbum, OutArtistPage } from '../api/music';
import { openAlbums, openRequest, requestOf, standing } from '../outside-music';
import { outArtistPage } from '../pages';
import { loading, type Load } from './load';
import { musicFlag } from './music.svelte';
import { followMusic, put } from './music-live';
import { newer } from './request-live';
import { session } from './session.svelte';
import { answer, hold, taken } from './visit.svelte';

/** So many times without an answer before the page says so; it goes on asking after that, too. */
const PATIENT = 5;

/** An artist as the outside catalogue knows them, with the requests for them and their albums, kept up to date while a page shows them.
 *  `id`: their number there, empty as long as nobody knows it or nobody may ask. */
export class OutArtist {
  id: () => string;
  view = $state<Load<OutArtistPage>>(loading);
  list = $state<MusicRequest[]>([]);
  row = $derived.by(() => requestOf(this.list, this.id()));
  artist = $derived.by(() => (this.view.kind === 'ready' ? this.view.data.artist : undefined));
  albums = $derived.by(() => (this.view.kind === 'ready' ? this.view.data.albums : []));
  partial = $derived.by(() => this.view.kind === 'ready' && !!this.view.data.partial);
  stand = $derived.by(() => standing(this.artist?.requested, this.row) ?? openRequest(this.list, this.id()));
  /** How many albums asking for all of them would bring. */
  open = $derived.by(() => openAlbums(this.albums).length);
  /** The rest of the albums is on its way; it is asked for less and less often. */
  filling = $derived.by(() => this.partial && this.#asks && this.view.kind === 'ready' && (this.view.data.retryAfterSecs ?? 60) < 10);
  #tries = 0;
  /** So often in a row nobody answered while there is nothing to show. */
  #misses = 0;
  /** The rest is asked for again by itself: not for ever, and only while somebody is there. */
  #asks = $state(true);
  #timer: ReturnType<typeof setTimeout> | undefined;
  #left = false;
  /** Counts what changed here by hand or by word of the server: an answer asked for before that is older. */
  #changes = 0;

  constructor(id: () => string) {
    this.id = id;
    $effect(() => {
      void id();
      this.#tries = 0;
      this.#misses = 0;
      this.#asks = true;
      this.#left = false;
      if (musicFlag.ready) untrack(() => void this.load());
      return () => {
        this.#left = true;
        clearTimeout(this.#timer);
      };
    });
    // How it stands moves by itself while the page is open.
    $effect(() => {
      if (!musicFlag.ready || !id()) return;
      return untrack(() => this.#follow());
    });
  }

  asked = (a: OutAlbum) => standing(a.requested, requestOf(this.list, a.mbid)) ?? openRequest(this.list, a.mbid);

  load = async (): Promise<void> => {
    const i = this.id();
    // Seen before: it stands there at once and is asked for behind it.
    const old = i ? taken(outArtistPage, i) : undefined;
    this.view = old?.kind === 'ready' ? old : loading;
    if (i) await this.look(false);
  };
  /** Reads it again without emptying the page; without an answer it stays as it is. */
  look = async (anew = true): Promise<void> => {
    const i = this.id();
    let before: number;
    let next: Load<OutArtistPage>;
    let mine: MusicRequest[] | null;
    do {
      before = this.#changes;
      [next, mine] = await Promise.all([answer(outArtistPage, i, anew), v1.musicRequests(!musicFlag.rights?.manage).catch(() => null)]);
      if (i !== this.id()) return;
      anew = true;
    } while (before !== this.#changes);
    if (mine) this.list = mine;
    // A part does not take away what is known already.
    const less = next.kind === 'ready' && !!next.data.partial && this.view.kind === 'ready' && next.data.albums.length < this.albums.length;
    if (less && next.kind === 'ready') this.#show({ ...next.data, albums: this.albums });
    else if (next.kind === 'ready' || this.view.kind !== 'ready') {
      const passing = next.kind === 'offline' || (next.kind === 'error' && !!next.passing);
      this.#misses = passing ? this.#misses + 1 : 0;
      // A source that is busy for a moment is no error of the page: it goes on waiting and asks again.
      if (!passing || this.#misses > PATIENT) this.view = next;
    }
    this.#again();
  };
  /** After every look, also one without an answer. */
  #again() {
    clearTimeout(this.#timer);
    const wait = this.view.kind === 'ready' ? this.view.data.retryAfterSecs : this.#misses > PATIENT ? 30 : this.#misses ? 2 : undefined;
    this.#asks = !!wait && this.#tries < 12 && !this.#left;
    if (!wait || !this.#asks) return;
    this.#timer = setTimeout(() => {
      this.#tries++;
      void this.look();
    }, Math.min(Math.max(wait, 1.4 ** this.#tries), 120) * 1000);
  }
  took = (r: MusicRequest | null): void => {
    this.#changes++;
    this.list = [...(r ? [r] : []), ...this.list.filter((x) => x.mbid !== this.id())];
    if (this.view.kind === 'ready') this.#show({ ...this.view.data, artist: { ...this.view.data.artist, requested: r } });
  };
  #show(data: OutArtistPage) {
    this.view = { kind: 'ready', data };
    hold(outArtistPage, this.id(), data);
  }
  #albums(change: (a: OutAlbum) => OutAlbum) {
    if (this.view.kind === 'ready') this.#show({ ...this.view.data, albums: this.albums.map(change) });
  }
  #follow() {
    return followMusic({
      look: this.look,
      now: () => [this.stand, ...this.albums.map((a) => a.requested ?? null)].filter((r) => !!r),
      told: (r) => {
        this.#changes++;
        if (r.mbid !== this.id() && !this.albums.some((a) => a.mbid === r.mbid)) return;
        // Something is here: what is open has changed with it.
        if (r.state === 'available' || r.state === 'partially_available') return void this.look();
        if (r.mbid === this.id()) return this.took(newer(this.row, r));
        this.list = put(this.list, r, { id: session.user?.id, manage: musicFlag.rights?.manage });
        this.#albums((a) => (a.mbid === r.mbid ? { ...a, requested: r } : a));
      },
      gone: (was) => {
        this.#changes++;
        if (this.row?.id === was || this.artist?.requested?.id === was) return this.took(null);
        this.list = this.list.filter((r) => r.id !== was);
        this.#albums((a) => (a.requested?.id === was ? { ...a, requested: null } : a));
      }
    }).stop;
  }
}
