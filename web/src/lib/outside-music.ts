// Music that is not on this server: what a tile already knew about it, so its page has a head at once and also while the outside
// catalogue does not answer. Kept for this visit only.
import { resolve } from '$app/paths';
import type { AlbumCard, ArtistCard, MusicRequest, OutAlbum, OutSearch, OutSong, RequestRef } from './api/music';
import { t } from './i18n';

export type Outside = { mbid: string; name: string; artist?: string; artistMbid?: string; type?: string; url?: string };
const seen = new Map<string, Outside>();
const keep = (o: Outside) => seen.set(o.mbid, { ...seen.get(o.mbid), ...Object.fromEntries(Object.entries(o).filter(([, v]) => v)) } as Outside);

export const known = (mbid: string): Outside | undefined => seen.get(mbid);
export const outAlbum = (o: Outside): string => (keep(o), resolve('/music/requests/album/[id]', { id: o.mbid }));
export const outArtist = (o: Outside): string => (keep(o), resolve('/music/requests/artist/[id]', { id: o.mbid }));

/** The page of somebody on a song: the one here first, else the one outside. Only a name leads nowhere. */
export const personHref = (p: { id?: string; libraryArtistId?: string; mbid?: string; name: string }): string => {
  const here = p.id ?? p.libraryArtistId;
  return here ? resolve('/music/artist/[id]', { id: here }) : p.mbid ? outArtist({ mbid: p.mbid, name: p.name }) : '';
};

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
const isSmall = (type: string | undefined) => /^(single|ep)$/i.test(type ?? '');
const sameName = (here: AlbumCard, out: OutAlbum) => !here.mbid && plain(here.title) === plain(out.title) && plain(here.artist?.name) === plain(out.artist);
/** Which album here is which one outside: by its number, or by title and artist where the one here has no number. A single and an album
 *  often share both, so the same kind comes first. What counts here as a single may be an album of which only some songs are here; an
 *  album is never a single. */
function pairs(here: AlbumCard[], out: OutAlbum[]): Map<string, AlbumCard> {
  const left = new Set(here);
  const found = new Map<string, AlbumCard>();
  for (const same of [
    (h: AlbumCard, o: OutAlbum) => h.id === o.libraryAlbumId || (!!h.mbid && h.mbid === o.mbid),
    (h: AlbumCard, o: OutAlbum) => sameName(h, o) && isSmall(h.kind) === isSmall(o.primaryType),
    (h: AlbumCard, o: OutAlbum) => sameName(h, o) && isSmall(h.kind)
  ])
    for (const o of out) {
      const mine = found.has(o.mbid) ? undefined : [...left].find((h) => same(h, o));
      if (!mine) continue;
      left.delete(mine);
      found.set(o.mbid, mine);
    }
  return found;
}
const sameArtist = (here: ArtistCard, out: { mbid: string; name: string }) => (here.mbid ? here.mbid === out.mbid : plain(here.name) === plain(out.name));

/** Of what the outside catalogue found only what is not here: what is here is shown already, and nothing is shown twice. */
export function notHereAlbums(found: OutAlbum[], here: AlbumCard[]): OutAlbum[] {
  const own = pairs(here, found);
  return found.filter((a) => !a.inLibrary && !a.libraryAlbumId && !own.has(a.mbid));
}
export const notHereMusic = (found: OutSearch, here: { artists: ArtistCard[]; albums: AlbumCard[] }): OutSearch => ({
  artists: found.artists.filter((a) => !a.inLibrary && !here.artists.some((h) => sameArtist(h, a))),
  albums: notHereAlbums(found.albums, here.albums)
});

export type Release = { key: string; title: string; /** `2026-12-31`, `2026` or nothing */ when: string; kind: 'album' | 'single' | 'ep' | 'live'; type?: string; here?: AlbumCard; out?: OutAlbum };
const smallKind = (type?: string): 'single' | 'ep' => (type?.toLowerCase() === 'ep' ? 'ep' : 'single');
/** Everything an artist put out, newest first: what is here and what is not in one list, nothing twice. */
export function releases(here: AlbumCard[], out: OutAlbum[]): Release[] {
  const own = pairs(here, out);
  const paired = new Set(own.values());
  const all: Release[] = out.map((o) => {
    const mine = own.get(o.mbid);
    const kind = isSmall(o.primaryType) ? smallKind(o.primaryType) : o.secondaryTypes?.some((s) => s === 'Live' || s === 'Compilation') ? 'live' : 'album';
    // The tile of an album that is here stays the same one when its number outside comes in.
    return { key: mine?.id ?? o.mbid, title: mine?.title ?? o.title, when: o.releaseDate ?? String(o.year ?? mine?.year ?? ''), kind, type: o.primaryType, here: mine, out: o };
  });
  for (const a of here) if (!paired.has(a)) all.push({ key: a.id, title: a.title, when: String(a.year ?? ''), kind: isSmall(a.kind) ? smallKind(a.kind) : 'album', type: a.kind, here: a });
  return all.sort((a, b) => b.when.localeCompare(a.when));
}
/** The newest that is out already. A sampler or a concert is nothing new. */
export const newest = (all: Release[], today: string): Release | undefined => all.find((r) => r.kind !== 'live' && !!r.when && r.when <= today);

/** The word on the button of a song: it names what is really asked for. */
export function songAskWord(s: Pick<OutSong, 'ask'>): string {
  if (s.ask?.kind === 'track') return t('Song anfragen');
  switch (s.ask?.type?.toLowerCase()) {
    case 'single':
      return t('Single anfragen');
    case 'ep':
      return t('EP anfragen');
    default:
      return t('Album anfragen');
  }
}
