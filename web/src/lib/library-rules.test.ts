import { describe, expect, it } from 'vitest';
import { lettersFit, offeredAreas, wishQuery, type Wish } from './library-rules';

const w = (o: Partial<Wish> = {}): Wish => ({ sort: 'latest', turned: false, filter: 'all', genre: '', ...o });

describe('library rules', () => {
  it('the engine orders: its own way round unless turned', () => {
    expect(wishQuery(w())).toEqual({ sort: 'latest' });
    expect(wishQuery(w({ turned: true }))).toEqual({ sort: 'latest', order: 'asc' });
    expect(wishQuery(w({ sort: 'name' }))).toEqual({ sort: 'name' });
    expect(wishQuery(w({ sort: 'name', turned: true }))).toEqual({ sort: 'name', order: 'desc' });
  });
  it('the engine filters, a genre takes the place of the filter', () => {
    expect(wishQuery(w({ filter: 'begun' }))).toEqual({ sort: 'latest', begun: true });
    expect(wishQuery(w({ filter: 'unwatched' }))).toEqual({ sort: 'latest', played: false });
    expect(wishQuery(w({ filter: 'watchlist' }))).toEqual({ sort: 'latest', favorite: true });
    expect(wishQuery(w({ filter: 'watched' }))).toEqual({ sort: 'latest', played: true });
    expect(wishQuery(w({ filter: 'uhd' }))).toEqual({ sort: 'latest', resolution: 'uhd' });
    expect(wishQuery(w({ filter: 'spoken' })).audio).toMatch(/^(de,deu,ger|en,eng)$/);
    expect(wishQuery(w({ sort: 'random', seed: 7 }))).toEqual({ sort: 'random', seed: 7 });
    expect(wishQuery(w({ filter: 'begun', genre: 'Drama' }))).toEqual({ sort: 'latest', genre: 'Drama' });
  });
  it('letters only where the engine counts the same list', () => {
    expect(lettersFit(w({ sort: 'name' }))).toBe(true);
    expect(lettersFit(w({ sort: 'name', genre: 'Drama' }))).toBe(true);
    expect(lettersFit(w({ sort: 'name', turned: true }))).toBe(false);
    expect(lettersFit(w({ sort: 'name', filter: 'begun' }))).toBe(false);
    expect(lettersFit(w())).toBe(false);
  });
  it('offers an area only when there is something in it', () => {
    expect(offeredAreas('series', { collections: 0, playlists: 2 })).toEqual(['series', 'playlists']);
    expect(offeredAreas('movies', { collections: 1, playlists: 0 })).toEqual(['movies', 'collections']);
  });
});
