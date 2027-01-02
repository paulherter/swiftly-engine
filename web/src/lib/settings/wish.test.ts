import { describe, expect, it } from 'vitest';
import type { RequestsMissing } from '../api/admin';
import { autoChoices, autoChosen, autoWord, missingNote } from './wish';

const note = (m: string) => missingNote(m as RequestsMissing);

describe('missingNote', () => {
  it('leads to the place where the missing part is set', () => {
    expect(note('arr')).toMatchObject({ to: 'arr', off: true });
    expect(note('sonarr')).toMatchObject({ to: 'arr', kind: 'sonarr' });
    expect(note('radarr')).toMatchObject({ to: 'arr', kind: 'radarr' });
    expect(note('seerr')).toMatchObject({ to: 'seerr', off: true });
    for (const m of ['tmdb', 'tmdbRestart', 'tmdbOwnRefused', 'tmdbRefused']) expect(note(m)).toMatchObject({ to: 'tmdb', off: true });
  });
  it('does not call it a stop while one kind still works', () => {
    expect(note('sonarr')!.off).toBe(false);
    expect(note('radarr')!.off).toBe(false);
  });
  it('an own key that TMDB refuses is not a missing key', () => expect(note('tmdbOwnRefused')!.title).not.toBe(note('tmdb')!.title));
  it('says nothing about a part it does not know', () => expect(note('later')).toBeNull());
});

describe('what goes without a yes', () => {
  const off = { movie: false, tv: false, movie4k: false, tv4k: false };
  it('says it in a word', () => {
    expect(autoWord(off, false)).toBe('By hand');
    expect(autoWord(off, true)).toBe('New people');
    expect(autoWord({ ...off, movie: true }, true)).toBe('Movies by itself');
    expect(autoWord({ movie: true, tv: true, movie4k: true, tv4k: true }, false)).toBe('Everything by itself');
  });
  it('offers new people only where Seerr brought that along', () => {
    expect(autoChoices(false)).toHaveLength(4);
    expect(autoChoices(true).at(-1)?.[0]).toBe('fresh');
    expect(autoChosen({ ...off, tv: true }, true)).toEqual(['tv', 'fresh']);
  });
});
