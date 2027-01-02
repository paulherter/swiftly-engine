import { describe, expect, it } from 'vitest';
import type { Item, SeasonEpisode } from '../api/types';
import { inOrder, missingOf } from './season-list';

const ep = (n?: number, end?: number) => ({ id: `e${n}`, kind: 'episode', title: `E${n}`, episodeNumber: n, episodeNumberEnd: end }) as Item;
const out = (...n: number[]): SeasonEpisode[] => n.map((number) => ({ number, title: `A${number}` }));
const names = (items: Item[], away: SeasonEpisode[]) => inOrder(items, away).map((r) => (r.item ? r.item.title : r.away!.title));

describe('a season that is partly here', () => {
  it('knows which episodes are missing', () => {
    expect(missingOf([ep(1), ep(3)], out(1, 2, 3, 4)).map((e) => e.number)).toEqual([2, 4]);
  });
  it('counts every episode of a double one as here', () => {
    expect(missingOf([ep(1, 2), ep(4)], out(1, 2, 3, 4)).map((e) => e.number)).toEqual([3]);
  });
  it('claims nothing when an episode has no number', () => {
    expect(missingOf([ep(1), ep(undefined)], out(1, 2))).toEqual([]);
  });
  it('puts the missing ones in their place', () => {
    expect(names([ep(2), ep(4)], out(5, 1, 3))).toEqual(['A1', 'E2', 'A3', 'E4', 'A5']);
  });
  it('keeps the keys apart when the catalogue names a number twice', () => {
    const keys = inOrder([ep(2)], out(1, 1, 3)).map((r) => r.key);
    expect(new Set(keys).size).toBe(4);
  });
  it('leaves a season that is complete as it is', () => {
    expect(names([ep(2), ep(1)], [])).toEqual(['E2', 'E1']);
  });
});
