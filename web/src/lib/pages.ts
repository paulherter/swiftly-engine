// What the pages with an address of their own fetch: once for the router, which asks before it opens the page, and for the page itself.
import { imageUrl, v1 } from './api/client';
import type { AlbumPage, ArtistPage, MixCard, MusicCover, MusicPlaylist, TrackRow } from './api/music';
import type { Playlist, PlaylistRow } from './api/playlists';
import type { Item, PersonDetail } from './api/types';
import { firstPart } from './long-list';
import type { Source } from './state/visit.svelte';

const cover = (c?: MusicCover | null) => (c ? imageUrl(c.itemId, 'primary', 640, c.tag) : undefined);

export const albumPage: Source<AlbumPage> = { name: 'album', get: (id) => v1.musicAlbum(id), picture: (d) => cover(d.album.cover) };
export const artistPage: Source<ArtistPage> = { name: 'artist', get: (id) => v1.musicArtist(id), picture: (d) => cover(d.artist.cover) };
export const musicList: Source<MusicPlaylist> = { name: 'music-playlist', get: firstPart, picture: (d) => cover(d.playlist.cover) };

export type MixPage = { card?: MixCard; tracks: TrackRow[] };
export const mixPage: Source<MixPage> = {
  name: 'mix',
  async get(id) {
    const [cards, tracks] = await Promise.all([v1.musicMixes(), v1.musicMix(id)]);
    return { card: cards.find((c) => c.id === id), tracks };
  },
  picture: (d) => cover(d.card?.cover ?? d.tracks[0]?.cover)
};

export type CollectionPage = { collection: Item; items: Item[]; total: number };
export const collectionPage: Source<CollectionPage> = {
  name: 'collection',
  async get(id) {
    const [collection, members] = await Promise.all([v1.item(id), v1.collectionItems(id, { limit: 500 })]);
    // Oldest first, like a film series is watched.
    const items = [...members.items].sort((a, b) => (a.year ?? 9999) - (b.year ?? 9999) || a.sortTitle.localeCompare(b.sortTitle));
    return { collection, items, total: members.total };
  }
};
export const personPage: Source<PersonDetail> = { name: 'person', get: (id) => v1.person(id) };

export type PlaylistPage = { playlist: Playlist; rows: PlaylistRow[] };
export const playlistPage: Source<PlaylistPage> = {
  name: 'playlist',
  async get(id) {
    const p = await v1.playlist(id, { limit: 500 });
    return { playlist: p.playlist, rows: p.items };
  }
};
