import { describe, expect, it } from 'vitest';
import { genreRows, isWhole, keywordsOf, languageRows, newRule, ruleLine, serviceOf } from './rule-rules';

describe('the rules for requests', () => {
  it('takes only the numbers of keywords', () => {
    expect(keywordsOf('210024, 5  5')).toEqual([210024, 5]);
    expect(keywordsOf('')).toEqual([]);
    expect(keywordsOf('anime')).toBeNull();
  });
  it('is whole with a name, a condition and a change', () => {
    const r = newRule(1);
    expect(isWhole(r)).toBe(false);
    expect(isWhole({ ...r, genres: [16] })).toBe(false);
    expect(isWhole({ ...r, genres: [16], profileId: 4 })).toBe(true);
    expect(isWhole({ ...r, name: ' ', genres: [16], profileId: 4 })).toBe(false);
  });
  it('keeps what is chosen in sight', () => {
    expect(genreRows('movie', [10765, 1]).slice(-2).map(([id]) => id)).toEqual([10765, 1]);
    expect(languageRows(['pl']).at(-1)).toEqual(['pl', 'pl']);
  });
  it('says for whom it is', () => {
    expect(ruleLine({ ...newRule(1), kind: 'tv', users: ['u2', 'gone'], keywords: [7] }, [['u2', 'Mara']]).split(' · ')[1].startsWith('Mara, ')).toBe(true);
    expect(ruleLine({ ...newRule(1), is4k: true, keywords: [7] }, []).split(' · ')[1]).toBe('4K');
    expect(ruleLine({ ...newRule(1), is4k: false, keywords: [7] }, [])).not.toContain('4K');
  });
  it('takes its choices from the connection such a request goes to', () => {
    const s = (id: string, kind: 'radarr' | 'sonarr', is4k: boolean, isDefault = false) => ({ id, kind, is4k, isDefault });
    const all = [s('uhd', 'radarr', true, true), s('old', 'radarr', false), s('hd', 'radarr', false, true), s('tv', 'sonarr', true)];
    const of = (r: object) => serviceOf({ ...newRule(1), ...r }, all)?.id;
    expect([of({}), of({ is4k: false }), of({ is4k: true })]).toEqual(['hd', 'hd', 'uhd']);
    expect([of({ kind: 'tv' }), of({ kind: 'tv', is4k: true }), of({ kind: 'tv', is4k: false })]).toEqual(['tv', 'tv', undefined]);
  });
});
