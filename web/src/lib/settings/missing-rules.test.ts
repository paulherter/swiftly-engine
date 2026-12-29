import { describe, expect, it } from 'vitest';
import type { MissingTitle } from '../api/admin';
import { t } from '../i18n';
import { mostMissing, missingCount, missingLine } from './missing-rules';

const film: MissingTitle = { id: 'a', kind: 'movie', title: 'Heat', year: 1995, within: null, missingSince: Date.UTC(2026, 9, 3, 12), parts: 0, edited: false, collected: false };
const since = /2026/;

describe('the missing titles of a library', () => {
  it('counts them', () => {
    expect(missingCount(1)).toBe(t('1 fehlender Titel'));
    expect(missingCount(12)).toBe(t('{n} fehlende Titel', { n: '12' }));
  });
  it('says what a title is part of, what goes with it and what is lost', () => {
    const plain = missingLine(film).split(' · ');
    expect(plain).toHaveLength(2);
    expect(plain[0]).toBe('1995');
    expect(plain[1]).toMatch(since);
    const episode = missingLine({ ...film, kind: 'episode', year: null, within: 'The Office' });
    expect(episode.startsWith('The Office · ')).toBe(true);
    const series = missingLine({ ...film, kind: 'series', parts: 12, edited: true, collected: true });
    for (const words of [t('{n} Folgen', { n: 12 }), t('von Hand geändert'), t('in einer Sammlung')]) expect(series).toContain(words);
    // One photo in an album: English has another word for one than for many.
    const album = missingLine({ ...film, kind: 'photo_album', year: null, parts: 1 });
    expect(album.startsWith(`${t('{one} Titel', { one: 1 })} · `)).toBe(true);
  });
  it('leads from the warning to the library that misses most, and nowhere when nothing is missing any more', () => {
    expect(mostMissing([{ id: 'a', total: 2 }, { id: 'b', total: 30 }, { id: 'c', total: 0 }])).toBe('b');
    expect(mostMissing([{ id: 'a', total: 0 }])).toBe('');
    expect(mostMissing([])).toBe('');
  });
  it('leads to the library the warning is about as long as something is missing there', () => {
    const all = [{ id: 'a', total: 2 }, { id: 'b', total: 30 }, { id: 'c', total: 0 }];
    expect(mostMissing(all, 'a')).toBe('a');
    expect(mostMissing(all, 'c')).toBe('b');
    expect(mostMissing(all, 'gone')).toBe('b');
  });
});
