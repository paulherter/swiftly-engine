import { describe, expect, it } from 'vitest';
import { AS_ALL, after, chosen, limitAfter, limitOf, options, twoSpans, word, type Row } from './person-requests';

const ROWS: Row[] = ['allowed', 'auto', 'others'];
const film = { quotaInherit: false, quotaMovies: 2, quotaSeries: 3, quotaSeasons: null, quotaDays: 7 };
const all = { quotaInherit: true, quotaMovies: null, quotaSeries: null, quotaSeasons: null, quotaDays: 7 };
const albums = { quotaInherit: false, quotaAlbums: 4, quotaDays: 30 };
const base = { film: { movies: 5, series: 2, seasons: 6, days: 7 }, music: { albums: null, days: 7 } };

describe('the rights for requests', () => {
  it('film and music can differ: looking at a sheet and closing it changes nothing', () => {
    for (const row of ROWS)
      for (let f = 0; f < 64; f++)
        for (let m = 0; m < 16; m++) {
          // Any mixture: whole and part of the masks of Seerr, every right of the music.
          const p = { film: ((f & 1 ? 32 : 0) | (f & 2 ? 2048 : 0) | (f & 4 ? 128 : 0) | (f & 8 ? 16_384 : 0) | (f & 16 ? 16 : 0) | (f & 32 ? 8_388_608 : 0)) >>> 0, music: m };
          expect(after(row, p, chosen(row, p))).toEqual({});
        }
  });
  it('one ring changes one right of one half', () => {
    const p = { film: 32 | 128 | 16_384, music: 1 | 8 };
    expect(after('allowed', p, ['request', 'music', '4k'])).toEqual({ film: p.film | 1024 | 2048 | 4096 });
    expect(after('allowed', p, ['request'])).toEqual({ music: 8 });
    expect(after('others', p, ['view', 'viewMusic', 'manageMusic'])).toEqual({ music: 13 });
    expect(after('auto', p, [])).toEqual({ film: 32 | 16_384 });
    expect(after('auto', p, ['music'])).toEqual({ film: 32 | 16_384, music: 11 });
  });
  it('a half that is not there is neither offered nor sent', () => {
    expect(options('auto', { film: 32, music: null })).toHaveLength(1);
    expect(options('others', { film: null, music: 9 }).map(([id]) => id)).toEqual(['viewMusic', 'manageMusic']);
    expect(after('allowed', { film: 0, music: null }, ['request', 'music'])).toEqual({ film: 32 | 262_144 | 524_288 });
  });
  it('the row says what is on', () => {
    const words = (f: number, m: number) => word('others', { film: f, music: m });
    expect(new Set([words(0, 0), words(16_384, 8), words(16, 4), words(16_384, 0)]).size).toBe(4);
    expect(words(16_384, 0)).toBe(words(16, 8));
  });
});

describe('the limit of a person', () => {
  it('two halves that differ are an own limit, and stay as they are', () => {
    expect([limitOf(all, { ...albums, quotaInherit: true }), limitOf(film, null), limitOf(all, albums), limitOf(null, { ...albums, quotaAlbums: null })]).toEqual(['all', 'own', 'own', 'none']);
    // Films follow everybody, music has a limit: only the music is changed, the films go on following.
    expect(limitAfter({ movies: AS_ALL, series: AS_ALL, seasons: AS_ALL, albums: '5', days: '30' }, all, albums, base)).toEqual({ music: { quotaInherit: false, quotaAlbums: 5, quotaDays: 30 } });
    expect(limitAfter({ movies: '2', series: '3', seasons: '', albums: '4', days: '7', musicDays: '30' }, film, albums, base)).toEqual({});
  });
  it('different times keep a field each', () => {
    expect([twoSpans(film, albums), twoSpans(film, { ...albums, quotaDays: 7 }), twoSpans(all, albums), twoSpans(film, null)]).toEqual([true, false, false, false]);
  });
  it('the first own number takes the others from everybody', () => {
    expect(limitAfter({ movies: '9', series: AS_ALL, seasons: AS_ALL, days: '7' }, all, null, base)).toEqual({ film: { quotaInherit: false, quotaMovies: 9, quotaSeries: 2, quotaSeasons: 6, quotaDays: 7 } });
    expect(limitAfter({ movies: AS_ALL, series: AS_ALL, seasons: AS_ALL, days: '7' }, film, null, base)).toEqual({ film: { ...film, quotaInherit: true } });
  });
});
