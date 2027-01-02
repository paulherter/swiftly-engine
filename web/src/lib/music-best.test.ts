import { expect, it } from 'vitest';
import type { MusicSearch, OutSearch, OutSong } from './api/music';
import { behind, bestOf, related } from './music-best';

const own = (o: { artists?: string[]; tracks?: string[]; albums?: string[] }) => ({ artists: (o.artists ?? []).map((name) => ({ id: name, name })), tracks: (o.tracks ?? []).map((title) => ({ id: title, title })), albums: (o.albums ?? []).map((title) => ({ id: title, title })) }) as unknown as MusicSearch;
const out = (...names: string[]) => ({ artists: names.map((name) => ({ mbid: name, name })), albums: [] }) as unknown as OutSearch;

it('the name that is meant stands on top, whatever kind it is', () => {
  expect(bestOf('mira', own({ artists: ['Mirage', 'Mira'], tracks: ['Mira Mira'] }), out())).toMatchObject({ kind: 'artist', id: 'Mira' });
  expect(bestOf('stay', own({ artists: ['The Stays'], tracks: ['Stay'] }), out())).toMatchObject({ kind: 'track', id: 'Stay' });
  expect(bestOf('beyonce', own({ artists: ['Beyoncé'] }), out())?.id).toBe('Beyoncé');
  expect(bestOf('xyz', own({ tracks: ['Something'] }), out())).toBeNull();
});
it('what is not here is on top only when nothing is here', () => {
  expect(bestOf('juno', own({}), out('Juno Vale'))).toMatchObject({ here: false, id: 'Juno Vale' });
  expect(bestOf('juno', own({ tracks: ['Juno song'] }), out('Juno'))).toMatchObject({ here: true, id: 'Juno song' });
});
it('songs from outside stand first themselves, and only the artist who was typed goes before them', () => {
  const songs = [{ mbid: 's', title: 'Juno', artists: [{ mbid: 'v', name: 'Vale' }] }] as OutSong[];
  expect(bestOf('juno', own({}), out('Juno Vale'), songs)).toBeNull();
  expect(bestOf('vale', own({}), out(), songs)).toMatchObject({ kind: 'artist', id: 'v', name: 'Vale' });
  expect(bestOf('juno', own({}), out('Juno Vale'), null)).toBeNull();
  expect(bestOf('juno', own({}), out('Juno'), null)).toMatchObject({ id: 'Juno' });
});
it('an artist who only shares a word with a song that was typed is left away', () => {
  const artists = [{ mbid: '1', name: 'Christmas' }, { mbid: '2', name: 'Wham!' }, { mbid: '3', name: 'The Last Christmas Band' }];
  const songs = [{ mbid: 's', title: 'Last Christmas', artists: [{ mbid: '2', name: 'Wham!' }] }] as OutSong[];
  const names = (word: string, s: OutSong[] | null) => related(word, artists, s).map((a) => a.name);
  expect(names('last christmas', songs)).toEqual(['Wham!', 'The Last Christmas Band']);
  expect(names('last christmas', null)).toEqual(['The Last Christmas Band']);
  expect(names('last christmas', [])).toHaveLength(3);
  expect(names('christmas', songs)).toHaveLength(3);
});
it('a later answer changes no place that is taken', () => {
  const x = (...l: string[]) => l.map((mbid) => ({ mbid }));
  expect(behind(x('b', 'a', 'gone'), x('a', 'c', 'b')).map((y) => y.mbid)).toEqual(['b', 'a', 'c']);
});
