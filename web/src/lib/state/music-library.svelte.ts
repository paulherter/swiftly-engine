import { v1 } from '../api/client';
import type { AlbumCard, ArtistCard, PlaylistCard } from '../api/music';
import { albumRow, artistRow, mixed, playlistRow, type LibKind, type LibOrder, type LibRow } from '../music-library-rules';
import { Pager } from './pager.svelte';

const none = async () => ({ items: [], total: 0, sort: '', sorts: [] });

/** One view of the library: the side bar and the page "Bibliothek" have one each, so a filter in one never changes the other. */
export class MusicLibrary {
  filter = $state<LibKind | null>(null);
  order = $state<LibOrder>('newest');
  playlists = $state.raw<PlaylistCard[]>([]);
  liked = $state(0);
  albums = $state(new Pager<AlbumCard>(none));
  artists = $state(new Pager<ArtistCard>(none));
  view = $state<'loading' | 'ready' | 'failed'>('loading');
  #run = 0;

  async load(): Promise<void> {
    const mine = ++this.#run;
    const albums = new Pager<AlbumCard>((cursor) => v1.musicAlbums({ sort: this.order, cursor, limit: 60 }));
    const artists = new Pager<ArtistCard>((cursor) => v1.musicArtists({ sort: this.order, cursor, limit: 60 }));
    // What stands stays until the answer is here.
    const [lists] = await Promise.all([
      v1.musicPlaylists().catch(() => null),
      albums.load(),
      artists.load(),
      v1.musicTracks({ favorite: true, limit: 1 }).then((p) => mine === this.#run && (this.liked = p.total), () => {})
    ]);
    if (mine !== this.#run) return;
    const failed = !lists || [albums, artists].some((p) => p.view.kind === 'error' || p.view.kind === 'offline');
    if (failed && this.view === 'ready') return;
    if (lists) this.playlists = lists;
    this.albums = albums;
    this.artists = artists;
    this.view = failed ? 'failed' : 'ready';
  }
  /** Only the playlists and the number of liked songs: after one was made, changed or deleted. */
  async again(): Promise<void> {
    if (this.view !== 'ready') return;
    const [lists, liked] = await Promise.all([v1.musicPlaylists().catch(() => null), v1.musicTracks({ favorite: true, limit: 1 }).catch(() => null)]);
    if (lists) this.playlists = lists;
    if (liked) this.liked = liked.total;
  }
  pick(kind: LibKind): void {
    this.filter = this.filter === kind ? null : kind;
  }
  sortBy(order: LibOrder): void {
    if (order === this.order) return;
    this.order = order;
    void this.load();
  }

  get rows(): LibRow[] {
    const albums = this.albums.items.map(albumRow);
    const artists = this.artists.items.map(artistRow);
    if (this.filter === 'playlist') return mixed(this.playlists.map(playlistRow), [], false, this.order);
    if (this.filter === 'album') return albums;
    if (this.filter === 'artist') return artists;
    const list = mixed(this.playlists.map(playlistRow), albums, this.albums.more, this.order);
    return this.albums.more ? list : [...list, ...artists];
  }
  get #next(): Pager<AlbumCard> | Pager<ArtistCard> | null {
    if (this.filter !== 'artist' && this.filter !== 'playlist' && this.albums.more) return this.albums;
    return this.filter !== 'album' && this.filter !== 'playlist' && this.artists.more ? this.artists : null;
  }
  get more(): boolean {
    return this.#next !== null;
  }
  get stuck(): boolean {
    return this.#next?.tail === 'failed';
  }
  loadMore(): void {
    void this.#next?.loadMore();
  }
  get bare(): boolean {
    return this.view === 'ready' && !this.playlists.length && !this.albums.items.length && !this.artists.items.length;
  }
}

/** The one of the side bar. */
export const sideLibrary = new MusicLibrary();
/** Everyone who shows playlists hears of a change. */
const heard = new Set<MusicLibrary>([sideLibrary]);
export const listens = (l: MusicLibrary) => (heard.add(l), () => void heard.delete(l));
export const libraryChanged = () => heard.forEach((l) => void l.again());
