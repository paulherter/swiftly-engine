// Music that is not on this server: what a tile already knew about it, so its page has a head at once and also while the outside
// catalogue does not answer. Kept for this visit only.
import { resolve } from '$app/paths';
import type { AlbumCard, ArtistCard, MusicRequest, OutAlbum, OutSearch, RequestRef } from './api/music';

export type Outside = { mbid: string; name: string; artist?: string; artistMbid?: string; type?: string; url?: string };
const seen = new Map<string, Outside>();
const keep = (o: Outside) => seen.set(o.mbid, { ...seen.get(o.mbid), ...Object.fromEntries(Object.entries(o).filter(([, v]) => v)) } as Outside);

export const known = (mbid: string): Outside | undefined => seen.get(mbid);
export const outAlbum = (o: Outside): string => (keep(o), resolve('/music/requests/album/[id]', { id: o.mbid }));
export const outArtist = (o: Outside): string => (keep(o), resolve('/music/requests/artist/[id]', { id: o.mbid }));

/** Over without a result: it may be asked for again. */
export const mayAskAgain = (r: Pick<RequestRef, 'state'> | null | undefined): boolean => !r || r.state === 'declined' || r.state === 'failed';

/** How it stands: as the page of the title says, with the percent from the list, which alone knows it. */
export const standing = (ref: RequestRef | null | undefined, row: MusicRequest | undefined): (RequestRef & Partial<Pick<MusicRequest, 'progress' | 'errorCode'>>) | null => (ref && row && ref.id === row.id ? row : (ref ?? null));

/** The request for this title in a list, the newest first. */
export const requestOf = (list: MusicRequest[], mbid: string): MusicRequest | undefined => list.find((r) => r.mbid === mbid);

/** The same without one that is over because it came: what the server no longer has is not "here". */
export const openRequest = (list: MusicRequest[], mbid: string): MusicRequest | undefined => list.find((r) => r.mbid === mbid && r.state !== 'available');

/** What asking for the whole artist would bring: what is neither here nor asked for already. */
export const openAlbums = (albums: OutAlbum[]): OutAlbum[] => albums.filter((a) => !a.inLibrary && mayAskAgain(a.requested));

const plain = (s: string | undefined): string => (s ?? '').toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean).join(' ');
/** The same album: by its number, or by title and artist where the one here has no number. */
const sameAlbum = (here: AlbumCard, out: OutAlbum) => (here.mbid ? here.mbid === out.mbid : plain(here.title) === plain(out.title) && plain(here.artist?.name) === plain(out.artist));
const sameArtist = (here: ArtistCard, out: { mbid: string; name: string }) => (here.mbid ? here.mbid === out.mbid : plain(here.name) === plain(out.name));

/** Of what the outside catalogue found only what is not here: what is here is shown already, and nothing is shown twice. */
export const notHereAlbums = (found: OutAlbum[], here: AlbumCard[]): OutAlbum[] => found.filter((a) => !a.inLibrary && !a.libraryAlbumId && !here.some((h) => sameAlbum(h, a)));
export const notHereMusic = (found: OutSearch, here: { artists: ArtistCard[]; albums: AlbumCard[] }): OutSearch => ({
  artists: found.artists.filter((a) => !a.inLibrary && !here.artists.some((h) => sameArtist(h, a))),
  albums: notHereAlbums(found.albums, here.albums)
});
