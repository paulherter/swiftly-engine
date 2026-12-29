import { describe, expect, it } from 'vitest';
import type { Item } from './api/types';
import { collectionLine, playlistLine, rowLine, titleCount, wideOf } from './list-rules';

const mk = (o: Partial<Item>): Item => ({ id: 'a', kind: 'movie', title: 'A', rev: 1, files: [], ...o }) as Item;

describe('the line under a collection', () => {
  it('has its own word for one title', () => {
    expect(titleCount(1)).toBe('1 title');
    expect(titleCount(4)).toBe('4 titles');
  });

  it('counts films and names the first and the last year', () => {
    expect(collectionLine([mk({ year: 2008 }), mk({ year: 2020 }), mk({ year: 2010 })], 3)).toBe('3 movies · 2008 to 2020');
    expect(collectionLine([mk({ year: 2008 })], 1)).toBe('1 movie · 2008');
    expect(collectionLine([mk({})], 1)).toBe('1 movie');
  });
  it('says titles once a series is among them, and that it is empty', () => {
    expect(collectionLine([mk({ year: 2008 }), mk({ kind: 'series', year: 2009 })], 2)).toBe('2 titles · 2008 to 2009');
    expect(collectionLine([], 0)).toBe('Still empty');
  });
});

describe('playlists', () => {
  it('adds up how long it runs', () => {
    expect(playlistLine([mk({ runtimeMs: 12 * 60000 }), mk({ runtimeMs: 25 * 60000 })])).toBe('2 titles · 37 min');
    expect(playlistLine([mk({})])).toBe('1 title');
    expect(playlistLine([])).toBe('Still empty');
  });
  it('says where an episode belongs', () => {
    expect(rowLine(mk({ year: 2012, runtimeMs: 720000 }))).toBe('2012 · 12 min');
    expect(rowLine(mk({ kind: 'episode', seasonNumber: 1, episodeNumber: 4, runtimeMs: 240000 }), { id: 's', title: 'Pepper&Carrot', rev: 1 })).toBe('Pepper&Carrot · S1 · E4 · 4 min');
  });
});

describe('the picture of the page', () => {
  it('takes the first wide one, then a poster, then none', () => {
    const p = { tag: 't' };
    expect(wideOf([mk({ id: 'x', images: { primary: p } }), mk({ id: 'y', images: { primary: p, backdrop: p } })])).toMatchObject({ id: 'y', kind: 'backdrop' });
    expect(wideOf([mk({ id: 'x', images: { primary: p } })])).toMatchObject({ id: 'x', kind: 'primary' });
    expect(wideOf([mk({})])).toBeNull();
  });
});
