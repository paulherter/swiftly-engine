import { describe, expect, it } from 'vitest';
import { condense, entryAt, letterAt } from './alphabet-rail';

const az = [...'ABCDEFGHIJKLMNOPQRSTUVWXYZ'];

describe('condense', () => {
  it('keeps all letters when they fit', () => expect(condense(az, 40)).toEqual(az));
  it('keeps the first and the last letter and spreads the rest', () => {
    const c = condense(['#', ...az], 9);
    expect(c).toHaveLength(9);
    expect(c[0]).toBe('#');
    expect(c[8]).toBe('Z');
  });
  it('never goes below two slots', () => expect(condense(az, 0)).toEqual(['A', 'Z']));
});

describe('entryAt', () => {
  it('maps the height to rows', () => {
    expect(entryAt(0, 100, 10)).toBe(0);
    expect(entryAt(55, 100, 10)).toBe(5);
    expect(entryAt(999, 100, 10)).toBe(9);
    expect(entryAt(-5, 100, 10)).toBe(0);
  });
  it('answers -1 for an empty strip', () => expect(entryAt(5, 100, 0)).toBe(-1));
});

describe('letterAt', () => {
  const e = [{ letter: '#', first: 0 }, { letter: 'A', first: 3 }, { letter: 'C', first: 9 }];
  it('is the last letter that has started', () => {
    expect(letterAt(e, 0)).toBe('#');
    expect(letterAt(e, 3)).toBe('A');
    expect(letterAt(e, 8)).toBe('A');
    expect(letterAt(e, 50)).toBe('C');
  });
});
