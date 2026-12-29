import { describe, expect, it } from 'vitest';
import type { LibrariesReport, OldLibrary } from '../api/import';
import { kindName, leftBehind, skippedLine } from './words';

describe('the words of the move', () => {
  it('names seasons', () => expect(kindName('season')).toBe('Seasons'));
  it('names a library that has no place here, whether the server left it out or not', () => {
    const lib = (name: string, kind: string, reason: OldLibrary['reason'] = null) => ({ name, kind, reason }) as OldLibrary;
    const libraries = [lib('Filme', 'movies'), lib('Heimvideos', 'photos', 'feature_off'), lib('Bilder', 'photos'), lib('Weg', 'movies', 'deselected')];
    expect(leftBehind({ libraries } as LibrariesReport)).toEqual(['Heimvideos', 'Bilder']);
  });
  it('leaves out what only the old server keeps for itself', () => {
    expect(skippedLine({ AggregateFolder: 1, Folder: 2, Genre: 8, PLACEHOLDER: 1, Person: 90, UserRootFolder: 1 })).toBe('');
    expect(skippedLine({ Audio: 3200, MusicAlbum: 12, Studio: 4 })).toBe('Music (3,200)');
  });
});
