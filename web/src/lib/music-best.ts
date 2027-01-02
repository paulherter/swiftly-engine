import type { MusicSearch, OutSearch, OutSong } from './api/music';

/** What stands on top of the search: the one hit whose name is meant. Something here goes before something that is not. */
export type Best = { kind: 'artist' | 'track' | 'album'; here: true; id: string } | { kind: 'artist' | 'album'; here: false; id: string; /** known from a song */ name?: string };

const plain = (s: string) => s.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
/** 3 the same, 2 it begins with it, 1 a word of it does, 0 found some other way. */
function near(name: string, q: string): number {
  const n = plain(name);
  return n === q ? 3 : n.startsWith(q) ? 2 : ` ${n}`.includes(` ${q}`) ? 1 : 0;
}
/** `songs`: what was found outside, the one that is meant first; `null` while that is not known yet. */
export function bestOf(word: string, own: MusicSearch, out: OutSearch, songs: OutSong[] | null = []): Best | null {
  const q = plain(word);
  if (!q) return null;
  type Row = { best: Best; n: number };
  const pick = (rows: Row[]) => rows.reduce<Row | null>((a, b) => (b.n > (a?.n ?? 0) ? b : a), null)?.best ?? null;
  const here = [
    ...own.artists.map((a): Row => ({ best: { kind: 'artist', here: true, id: a.id }, n: near(a.name, q) })),
    ...own.tracks.map((x): Row => ({ best: { kind: 'track', here: true, id: x.id }, n: near(x.title, q) })),
    ...own.albums.map((a): Row => ({ best: { kind: 'album', here: true, id: a.id }, n: near(a.title, q) }))
  ];
  // With something here on the page the top is taken: what comes from outside later does not push it down.
  if (here.length) return pick(here);
  // The songs outside come in the order in which they are meant and stand first themselves: only the artist who was typed goes before them.
  if (songs?.length) {
    const typed = songs.slice(0, 3).flatMap((s) => s.artists).find((a) => a.mbid && near(a.name, q) === 3);
    return typed ? { kind: 'artist', here: false, id: typed.mbid!, name: typed.name } : null;
  }
  const exact = out.artists.find((a) => near(a.name, q) === 3);
  if (!songs) return exact ? { kind: 'artist', here: false, id: exact.mbid } : null;
  return pick([...out.artists.map((a): Row => ({ best: { kind: 'artist', here: false, id: a.mbid }, n: near(a.name, q) })), ...out.albums.map((a): Row => ({ best: { kind: 'album', here: false, id: a.mbid }, n: near(a.title, q) }))]);
}

/** Several words are mostly a song, and the search for artists then brings whoever has one of them in the name. Those stay who sing one of the songs
 *  that were found or have the whole text in their name; all of them when no songs were found. `songs`: `null` while that is not known yet. */
export function related<T extends { mbid: string; name: string }>(word: string, artists: T[], songs: OutSong[] | null): T[] {
  const q = plain(word);
  if (!q.includes(' ') || songs?.length === 0) return artists;
  const sing = new Set((songs ?? []).flatMap((s) => s.artists.map((a) => a.mbid ?? a.name)));
  return artists.filter((a) => sing.has(a.mbid) || sing.has(a.name) || near(a.name, q) > 0);
}

/** The next answer for the same words: what stands there keeps its place, the new ones follow. */
export function behind<T extends { mbid: string }>(was: T[], next: T[]): T[] {
  const now = new Map(next.map((x) => [x.mbid, x]));
  const had = new Set(was.map((x) => x.mbid));
  return [...was.flatMap((x) => now.get(x.mbid) ?? []), ...next.filter((x) => !had.has(x.mbid))];
}
