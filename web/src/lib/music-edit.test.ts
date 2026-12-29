import { describe, expect, it } from 'vitest';
import { albumSteps, artistSteps, parseNo, parseYear, type AlbumForm } from './music-edit';

const was: AlbumForm = {
  title: 'Wrong', artist: 'Band', year: '2001', genres: ['Rock'],
  tracks: [
    { id: 't1', title: 'One', number: '1', disc: '1', artist: 'Band' },
    { id: 't2', title: 'Two', number: '2', disc: '1', artist: 'Band' }
  ]
};
const copy = (): AlbumForm => ({ ...was, genres: [...was.genres], tracks: was.tracks.map((x) => ({ ...x })) });

describe('music tag edit', () => {
  it('sends nothing when nothing changed', () => {
    expect(albumSteps('a', was, copy()).steps).toEqual([]);
  });
  it('sends the album and its changed tracks as one call', () => {
    const now = copy();
    now.title = ' Right ';
    now.genres = ['Rock', 'Jazz'];
    now.tracks[1].title = 'Second';
    now.tracks[1].number = '5';
    now.tracks[1].artist = 'Guest';
    const r = albumSteps('a', was, now);
    expect(r.problem).toBeUndefined();
    expect(r.steps).toEqual([
      { id: 'a', edit: { title: 'Right', genres: ['Rock', 'Jazz'], tracks: [{ id: 't2', title: 'Second', trackNumber: 5, trackArtist: 'Guest' }] } }
    ]);
  });
  it('sends only the tracks when the album itself did not change', () => {
    const now = copy();
    now.tracks[0].disc = '2';
    expect(albumSteps('a', was, now).steps).toEqual([{ id: 'a', edit: { tracks: [{ id: 't1', disc: 2 }] } }]);
  });
  it('sends a new album artist and a new year', () => {
    const now = copy();
    now.artist = 'Other';
    now.year = '1999';
    expect(albumSteps('a', was, now).steps[0].edit).toEqual({ albumArtist: 'Other', year: 1999 });
  });
  it('names the first wrong field and sends nothing for it', () => {
    const bad = (f: (n: AlbumForm) => void) => {
      const n = copy();
      f(n);
      return albumSteps('a', was, n).problem;
    };
    expect(bad((n) => (n.title = '  '))).toBe('title');
    expect(bad((n) => (n.artist = ''))).toBe('artist');
    expect(bad((n) => (n.year = '19x'))).toBe('year');
    expect(bad((n) => (n.tracks[0].number = 'x'))).toBe('number');
    expect(bad((n) => (n.tracks[0].disc = '0'))).toBe('disc');
    expect(bad((n) => (n.tracks[0].title = ''))).toBe('title');
  });
  it('parses years and numbers strictly', () => {
    expect(parseYear('')).toBeUndefined();
    expect(parseYear('1799')).toBeNull();
    expect(parseYear('2024')).toBe(2024);
    expect(parseNo('007', 0, 9999)).toBe(7);
    expect(parseNo('-1', 0, 9999)).toBeNull();
    expect(parseNo('100', 1, 99)).toBeNull();
  });
  it('edits an artist name and genres in one call', () => {
    expect(artistSteps('x', { name: 'A', genres: [] }, { name: 'A', genres: [] }).steps).toEqual([]);
    expect(artistSteps('x', { name: 'A', genres: [] }, { name: 'B', genres: ['Pop'] }).steps).toEqual([{ id: 'x', edit: { title: 'B', genres: ['Pop'] } }]);
    expect(artistSteps('x', { name: 'A', genres: [] }, { name: ' ', genres: [] }).problem).toBe('title');
  });
});
