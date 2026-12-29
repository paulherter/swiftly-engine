import { describe, expect, it } from 'vitest';
import type { ArrService } from '../api/admin';
import { bare, bodyOf, folderChoices, idChoices, namesOf, roleWord } from './arr-rules';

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
  it('names what is chosen, or counts it', () => {
    expect(namesOf([[5, 'anime'], [6, 'kids']], [6, 5])).toBe('anime, kids');
    expect(namesOf([], [6, 5])).toBe('2');
  });
});
