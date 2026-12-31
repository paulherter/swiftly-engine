import { untrack } from 'svelte';
import { v1 } from '../api/client';
import type { MusicRequest, OutAlbum, OutArtistPage } from '../api/music';
import { openAlbums, openRequest, requestOf, standing } from '../outside-music';
import { loading, settle, type Load } from './load';
import { musicFlag } from './music.svelte';
import { followMusic, put } from './music-live';
import { newer } from './request-live';
import { session } from './session.svelte';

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
  /** Counts what changed here by hand or by word of the server: an answer asked for before that is older. */
  #changes = 0;

  constructor(id: () => string) {
    this.id = id;
    $effect(() => {
      void id();
      if (musicFlag.ready) untrack(() => void this.load());
    });
    // How it stands moves by itself while the page is open.
    $effect(() => {
      if (!musicFlag.ready || !id()) return;
      return untrack(() => this.#follow());
    });
  }

  asked = (a: OutAlbum) => standing(a.requested, requestOf(this.list, a.mbid)) ?? openRequest(this.list, a.mbid);

  load = async (): Promise<void> => {
    this.view = loading;
    if (this.id()) await this.look();
  };
  /** Reads it again without emptying the page; without an answer it stays as it is. */
  look = async (): Promise<void> => {
    const i = this.id();
    let before: number;
    let next: Load<OutArtistPage>;
    let mine: MusicRequest[] | null;
    do {
      before = this.#changes;
      [next, mine] = await Promise.all([settle(() => v1.outArtist(i)), v1.musicRequests(!musicFlag.rights?.manage).catch(() => null)]);
      if (i !== this.id()) return;
    } while (before !== this.#changes);
    if (mine) this.list = mine;
    if (next.kind === 'ready' || this.view.kind !== 'ready') this.view = next;
  };
  took = (r: MusicRequest | null): void => {
    this.#changes++;
    this.list = [...(r ? [r] : []), ...this.list.filter((x) => x.mbid !== this.id())];
    if (this.view.kind === 'ready') this.view = { kind: 'ready', data: { ...this.view.data, artist: { ...this.view.data.artist, requested: r } } };
  };
  #albums(change: (a: OutAlbum) => OutAlbum) {
    if (this.view.kind === 'ready') this.view = { kind: 'ready', data: { ...this.view.data, albums: this.albums.map(change) } };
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
