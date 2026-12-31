import { describe, expect, it } from 'vitest';
import type { LibrariesReport, OldLibrary } from '../api/import';
import { kindName, leftBehind, skippedLine, stepLine } from './words';

describe('the words of the move', () => {
  it('counts what the old server was asked for, from the first person on, and is silent without numbers', () => {
    expect(stepLine({ step: 'states', done: 3, total: 25 })).toBe('Person 4 of 25');
    expect(stepLine({ step: 'rights', done: 25, total: 25 })).toBe('Person 25 of 25');
    expect(stepLine({ step: 'titles', done: 12_000, total: 60_460 })).toBe('12,000 of 60,460 titles');
    expect(stepLine({ step: 'collections', done: 0, total: 528 })).toBe('Collection 1 of 528');
    expect(stepLine({ step: 'compare', done: 0, total: 0 })).toBe('');
    expect(stepLine(null)).toBe('');
  });
  it('names seasons, collections, playlists and artists', () => expect(['season', 'collection', 'playlist', 'artist'].map(kindName)).toEqual(['Seasons', 'Collections', 'Playlists', 'Artists']));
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
