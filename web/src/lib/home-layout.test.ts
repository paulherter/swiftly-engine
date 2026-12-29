import { describe, expect, it } from 'vitest';
import { arrange, dropIndex, isCustom, latestName, move, setHidden, toSave, type Section } from './home-layout';

const av: Section[] = [
  { id: 'continue', label: 'A' },
  { id: 'nextUp', label: 'B' },
  { id: 'latest:1', label: 'C' },
  { id: 'latest:2', label: 'D' }
];

describe('arrange', () => {
  it('is the default order when nothing is saved', () => {
    expect(arrange(av, []).map((r) => r.id)).toEqual(['continue', 'nextUp', 'latest:1', 'latest:2']);
  });
  it('keeps the saved order and hidden flags, skips rows that are gone, appends new ones', () => {
    const rows = arrange(av, [{ id: 'latest:1', hidden: false }, { id: 'old', hidden: false }, { id: 'continue', hidden: true }]);
    expect(rows.map((r) => [r.id, r.hidden])).toEqual([['latest:1', false], ['continue', true], ['nextUp', false], ['latest:2', false]]);
  });
  it('ignores a repeated id', () => {
    expect(arrange(av, [{ id: 'nextUp', hidden: true }, { id: 'nextUp', hidden: false }]).filter((r) => r.id === 'nextUp')).toHaveLength(1);
  });
});

describe('toSave', () => {
  it('keeps ids this page does not know', () => {
    const saved = [{ id: 'music', hidden: true }];
    const out = toSave(arrange(av, saved), saved);
    expect(out.at(-1)).toEqual({ id: 'music', hidden: true });
    expect(out).toHaveLength(5);
  });
});

describe('move and drop', () => {
  it('moves and clamps', () => {
    expect(move([1, 2, 3], 0, 2)).toEqual([2, 3, 1]);
    expect(move([1, 2, 3], 2, -5)).toEqual([3, 1, 2]);
    const same = [1, 2];
    expect(move(same, 1, 1)).toBe(same);
    expect(move(same, 5, 0)).toBe(same);
  });
  it('turns pointer travel into a slot', () => {
    expect(dropIndex(1, 130, 60, 4)).toBe(3);
    expect(dropIndex(1, -500, 60, 4)).toBe(0);
    expect(dropIndex(2, 20, 60, 4)).toBe(2);
    expect(dropIndex(0, 10, 0, 4)).toBe(3);
  });
});

describe('isCustom', () => {
  it('is false for the default and true for a hidden or moved row', () => {
    expect(isCustom(arrange(av, []), av)).toBe(false);
    expect(isCustom(setHidden(arrange(av, []), 'nextUp', true), av)).toBe(true);
    expect(isCustom(move(arrange(av, []), 0, 1), av)).toBe(true);
  });
});

describe('latestName', () => {
  const row = (name: string, ...kinds: string[]) => ({ name, items: kinds.map((kind) => ({ kind })) });
  it('names a row by its kind and by its library only where the kind is not enough', () => {
    const films = row('Movies', 'movie', 'movie');
    const tv = row('TV', 'series');
    const mix = row('Test', 'movie', 'series');
    expect(latestName(films, [films, tv, mix])).toEqual({ title: 'Zuletzt hinzugefügte Filme', name: 'Movies' });
    expect(latestName(tv, [films, tv, mix])).toEqual({ title: 'Zuletzt hinzugefügte Serien', name: 'TV' });
    expect(latestName(mix, [films, tv, mix])).toEqual({ title: 'Zuletzt in {name}', name: 'Test' });
    expect(latestName(films, [films, row('Kids', 'movie')])).toEqual({ title: 'Zuletzt in {name}', name: 'Movies' });
    expect(latestName(mix, [mix])).toEqual({ title: 'Zuletzt hinzugefügt', name: 'Test' });
  });
});
