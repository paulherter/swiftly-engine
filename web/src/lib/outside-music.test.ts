import { describe, expect, it } from 'vitest';
import type { AlbumCard, OutAlbum } from './api/music';
import { newest, notHereAlbums, personHref, releases, songAskWord } from './outside-music';

const here = (id: string, title: string, year?: number, more: Partial<AlbumCard> = {}): AlbumCard => ({ id, title, sortTitle: title, artist: { id: 'a', name: 'Band' }, year, trackCount: 1, isFavorite: false, addedAt: 0, ...more });
const out = (mbid: string, title: string, when: string | undefined, more: Partial<OutAlbum> = {}): OutAlbum => ({ mbid, title, artist: 'Band', primaryType: 'Album', year: when ? Number(when.slice(0, 4)) : undefined, releaseDate: when?.length === 10 ? when : undefined, coverUrl: '', inLibrary: false, ...more });

describe('releases', () => {
  it('is one list from new to old, what is here beside what is missing, nothing twice', () => {
    const all = releases(
      [here('l1', 'Violett', 2024, { mbid: 'm1' }), here('l2', 'Ohne Nummer', 2020), here('l3', 'Nur hier', 2022)],
      [out('m9', 'Neu', '2026-05-01'), out('m1', 'Violett (Deluxe)', '2024-03-02'), out('m2', 'ohne  nummer!', '2020'), out('m3', 'Alt', '1999')]
    );
    expect(all.map((r) => [r.title, r.here?.id, r.out?.mbid])).toEqual([
      ['Neu', undefined, 'm9'],
      ['Violett', 'l1', 'm1'],
      ['Nur hier', 'l3', undefined],
      ['Ohne Nummer', 'l2', 'm2'],
      ['Alt', undefined, 'm3']
    ]);
  });
  it('keeps singles, and concerts and samplers, apart from the albums', () => {
    const all = releases([here('l1', 'Einzeln', 2024, { kind: 'single' })], [out('m1', 'EP', '2023', { primaryType: 'EP' }), out('m2', 'Live', '2022', { secondaryTypes: ['Live'] }), out('m3', 'Film', '2021', { secondaryTypes: ['Soundtrack'] })]);
    expect(all.map((r) => r.kind)).toEqual(['small', 'small', 'live', 'album']);
  });
  it('takes the kind from outside for what is here', () => expect(releases([here('l1', 'Hit', 2024, { mbid: 'm1' })], [out('m1', 'Hit', '2024', { primaryType: 'Single' })])[0]!.kind).toBe('small'));
  it('does not take a single for the album of the same name', () => {
    const both = [out('s', 'Hit', '2024-02-01', { primaryType: 'Single' }), out('a', 'Hit', '2024-01-01')];
    const pair = (kind: AlbumCard['kind'], o = both) => releases([here('l1', 'Hit', 2024, { kind })], o).filter((r) => r.here).map((r) => r.out?.mbid);
    expect(pair('album')).toEqual(['a']);
    expect(pair('single')).toEqual(['s']);
    expect(pair('album', both.slice(0, 1))).toEqual([undefined]);
    // Only some songs of an album are here: it counts as a single, and is still that album.
    expect(pair('single', both.slice(1))).toEqual(['a']);
    expect(notHereAlbums(both, [here('l1', 'Hit', 2024, { kind: 'album' })]).map((a) => a.mbid)).toEqual(['s']);
  });
  it('stands an album without a year at the end', () => expect(releases([], [out('m1', 'Ohne', undefined), out('m2', 'Mit', '1970')]).map((r) => r.title)).toEqual(['Mit', 'Ohne']));
});

describe('newest', () => {
  const all = releases([], [out('m1', 'Kommt noch', '2027-02-01'), out('m2', 'Live', '2026-12-01', { secondaryTypes: ['Live'] }), out('m3', 'Da', '2026-11-01'), out('m4', 'Ohne', undefined)]);
  it('is out already and no concert', () => expect(newest(all, '2026-12-31')?.title).toBe('Da'));
  it('is nothing when nobody knows when', () => expect(newest(releases([], [out('m4', 'Ohne', undefined)]), '2026-12-31')).toBeUndefined());
});

describe('personHref', () => {
  it('leads here before it leads outside, and a bare name nowhere', () => {
    expect(personHref({ name: 'A', libraryArtistId: 'ar1', mbid: 'm' })).toContain('/music/artist/ar1');
    expect(personHref({ name: 'A', mbid: 'm' })).toContain('/music/requests/artist/m');
    expect(personHref({ name: 'A' })).toBe('');
  });
});

it('the button of a song says what is asked for', () => {
  const word = (kind: 'track' | 'album', type?: string) => songAskWord({ ask: { kind, mbid: 'm', title: 'x', type } });
  expect([word('track'), word('album', 'Single'), word('album', 'EP'), word('album', 'Album'), word('album')]).toEqual(['Request song', 'Request single', 'Request EP', 'Request album', 'Request album']);
});
