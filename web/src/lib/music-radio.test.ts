import { describe, expect, it } from 'vitest';
import type { TrackRow } from './api/music';
import { addToEnd, emptyQueue, setQueue } from './music-queue';
import { RADIO_BACK, RADIO_LOW, mixName, mixSub, genreRadioShown, radioExclude, radioFresh, radioWants } from './music-radio';
import { genreSeed, radioGenre } from './api/music';

const tr = (n: number) => ({ id: `t${n}`, title: `Song ${n}` }) as unknown as TrackRow;
const many = (from: number, n: number) => Array.from({ length: n }, (_, i) => tr(from + i));

describe('radio rules', () => {
  it('wants more only when few songs are left and nothing is on the way', () => {
    const q = setQueue(emptyQueue(), many(0, 20), 0, false);
    expect(radioWants(q, false)).toBe(false);
    const low = setQueue(emptyQueue(), many(0, 20), 20 - RADIO_LOW, false);
    expect(radioWants(low, false)).toBe(true);
    expect(radioWants(low, true)).toBe(false);
    expect(radioWants(emptyQueue(), false)).toBe(false);
  });

  it('tells the server the last songs of the queue, at most RADIO_BACK', () => {
    const q = setQueue(emptyQueue(), many(0, RADIO_BACK + 50), 0, false);
    const ex = radioExclude(q);
    expect(ex).toHaveLength(RADIO_BACK);
    expect(ex[RADIO_BACK - 1]).toBe(`t${RADIO_BACK + 49}`);
  });

  it('drops songs that already stand in the queue and doubles inside the batch', () => {
    const q = addToEnd(setQueue(emptyQueue(), many(0, 5), 0, false), many(5, 3));
    const fresh = radioFresh(q, [tr(2), tr(9), tr(9), tr(10), tr(7)]);
    expect(fresh.map((x) => x.id)).toEqual(['t9', 't10']);
  });

  it('a batch of only known songs adds nothing (the radio stops instead of looping)', () => {
    const q = setQueue(emptyQueue(), many(0, 5), 0, false);
    expect(radioFresh(q, many(0, 5))).toEqual([]);
  });
});

describe('mix names', () => {
  it('names the artist and decade mixes', () => {
    expect(mixName({ kind: 'artist', artist: 'Alpha Band' })).toBe('Mix: Alpha Band');
    expect(mixName({ kind: 'decade', decade: 1990 })).toBe('The 90s');
    expect(mixName({ kind: 'decade', decade: 2000 })).toBe('The 00s');
    expect(mixName({ kind: 'genre', genre: 'Jazz' })).toBe('Jazz mix');
  });
  it('names the weekly picks', () => {
    expect(mixName({ kind: 'weekly' })).toBe('Weekly picks');
    expect(mixSub({ kind: 'weekly', trackCount: 12 })).toBe('New for you · 12 songs');
  });
  it('tells a genre radio seed from an item id', () => {
    expect(radioGenre(genreSeed('Drum & Bass'))).toBe('Drum & Bass');
    expect(radioGenre('0123abcd')).toBeUndefined();
  });
});

describe('genre radio button', () => {
  it('shows only on a genre page whose genre holds albums', () => {
    expect(genreRadioShown('Pop', 2)).toBe(true);
    expect(genreRadioShown('Pop', 0)).toBe(false);
    expect(genreRadioShown('', 40)).toBe(false);
  });
});
