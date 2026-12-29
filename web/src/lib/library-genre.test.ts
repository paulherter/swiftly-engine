import { describe, expect, it } from 'vitest';
import { genreKey, genreSearch, isPicked, spelled, toggleGenre } from './library-genre';
import { queryParam } from './format';

const genres = [{ name: 'Drama', count: 3 }, { name: 'Sci-Fi & Fantasy', count: 1 }];

describe('genre in the address', () => {
  it('writes nothing without a genre and escapes the name', () => {
    expect(genreSearch('')).toBe('');
    expect(genreSearch('Sci-Fi & Fantasy')).toBe('?genre=Sci-Fi%20%26%20Fantasy');
  });
  it('reads back what it wrote, in a plain and in a hash address', () => {
    const search = genreSearch('Sci-Fi & Fantasy');
    expect(queryParam({ hash: '', search }, 'genre')).toBe('Sci-Fi & Fantasy');
    expect(queryParam({ hash: `#/library/movies${search}`, search: '' }, 'genre')).toBe('Sci-Fi & Fantasy');
    expect(queryParam({ hash: '', search: '' }, 'genre')).toBe('');
  });
});

describe('picking a genre', () => {
  it('lights a chip and clears it with a second tap, whatever the case', () => {
    expect(toggleGenre('', 'Drama')).toBe('Drama');
    expect(toggleGenre('Drama', 'Drama')).toBe('');
    expect(toggleGenre('drama', 'Drama')).toBe('');
    expect(toggleGenre('Drama', 'Sci-Fi & Fantasy')).toBe('Sci-Fi & Fantasy');
  });
  it('lights only the picked chip', () => {
    expect(isPicked('drama', 'Drama')).toBe(true);
    expect(isPicked('', 'Drama')).toBe(false);
    expect(isPicked('Drama', 'Sci-Fi & Fantasy')).toBe(false);
  });
  it('takes the server spelling, keeps an unknown genre as typed', () => {
    expect(spelled(genres, 'drama')).toBe('Drama');
    expect(spelled(genres, 'Polka')).toBe('Polka');
  });
});

describe('genre key', () => {
  it('stays the same when /genres respells the address genre', () => {
    expect(genreKey('drama')).toBe(genreKey(spelled(genres, 'drama')));
    expect(genreKey(' Drama ')).toBe('drama');
    expect(genreKey('')).toBe('');
  });
});
