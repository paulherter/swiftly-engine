import { describe, expect, it } from 'vitest';
import type { ArrService } from '../api/admin';
import { animeNote, arrDetails, bare, bodyOf, firstOr, folderChoices, idChoices, known, namesOf, roleWord, useChoices, useOf } from './arr-rules';

const x: ArrService = { id: 'a', kind: 'sonarr', name: 'Sonarr', url: 'http://sonarr:8989/', isDefault: true, is4k: false, profileId: 4, tags: [5], animeTags: [6], monitorNewSeasons: false };
describe('Radarr and Sonarr', () => {
  it('sends the whole connection with the change on top, and never a key', () => {
    const b = bodyOf(x, { rootFolder: '/tv' });
    expect(b).toMatchObject({ kind: 'sonarr', name: 'Sonarr', profileId: 4, tags: [5], animeTags: [6], monitorNewSeasons: false, seasonFolder: true, rootFolder: '/tv', isDefault: true });
    expect('apiKey' in b).toBe(false);
    expect('id' in b).toBe(false);
  });
  it('keeps what only Seerr or the engine set', () => {
    const more = { animeSeriesType: 'standard', tagRequests: true };
    expect(bodyOf({ ...x, ...more })).toMatchObject(more);
    expect('animeSeriesType' in bodyOf(x)).toBe(false);
  });
  it('shows a short address', () => {
    expect(bare(x.url)).toBe('sonarr:8989');
    expect(roleWord({ is4k: true, isDefault: true })).toBe('4K');
  });
  it('keeps a saved choice the service no longer has', () => {
    expect(idChoices([{ id: 4, name: 'HD' }], 9, 'S').map(([v]) => v)).toEqual([null, 4, 9]);
    expect(idChoices(undefined, 9, 'S')).toEqual([[null, 'S'], [9, '']]);
    expect(folderChoices([{ id: 1, path: '/a', freeSpace: null }], '/b', 'S')).toEqual([[null, 'S'], ['/a', '/a'], ['/b', '/b']]);
  });
  it('says what a connection is used for, as the server picks it', () => {
    const second = { ...x, id: 'b', isDefault: false };
    expect(useOf(x, [x])).toBe('normal');
    expect(useOf({ ...x, is4k: true }, [x])).toBe('4k');
    expect(useOf(second, [x, second])).toBe('asked');
    // Alone it gets the requests, default or not.
    expect(useOf(second, [second])).toBe('normal');
    expect(useChoices(x, [x]).map(([v]) => v)).toEqual(['normal', '4k']);
    expect(useChoices(x, [x, second]).map(([v]) => v)).toEqual(['normal', '4k', 'asked']);
  });
  it('shows the first one where nothing is chosen: that is what is taken', () => {
    expect(firstOr([4, 7], null)).toBe(4);
    expect(firstOr([4, 7], 7)).toBe(7);
    expect(firstOr(undefined, null)).toBeNull();
    expect(known([[null, 'S'], [4, 'HD']], true)).toEqual([[4, 'HD']]);
    expect(known([[null, 'S']], false)).toEqual([[null, 'S']]);
  });
  it('counts what is set by hand', () => {
    expect(arrDetails(x)).toEqual([null]);
    expect(arrDetails({ ...x, seasonFolder: false })).toEqual([false]);
    expect(animeNote({ ...x, animeTags: [] }, null)).toBe('Same as above');
    expect(animeNote(x, null)).not.toBe('Same as above');
  });
  it('names what is chosen, or counts it', () => {
    expect(namesOf([[5, 'anime'], [6, 'kids']], [6, 5])).toBe('anime, kids');
    expect(namesOf([], [6, 5])).toBe('2');
  });
});
