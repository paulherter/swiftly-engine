import { describe, expect, it } from 'vitest';
import { chapterAt, cutShares, trackPieces, planChapters } from './chapters';

const ms = (s: number, name?: string) => ({ startMs: s * 1000, name });
const film = planChapters([ms(0, 'Anfang'), ms(540, 'Der Hafen'), ms(1260), ms(2040, 'Nordlicht')]);

describe('chapters', () => {
  it('maps the plan list to seconds, a missing name to empty', () => {
    expect(film.map((c) => c.from)).toEqual([0, 540, 1260, 2040]);
    expect(film[2].name).toBe('');
    expect(planChapters(undefined)).toEqual([]);
  });
  it('finds the current chapter from the time', () => {
    expect(chapterAt(0, film)).toBe(0);
    expect(chapterAt(539.9, film)).toBe(0);
    expect(chapterAt(540, film)).toBe(1);
    expect(chapterAt(5000, film)).toBe(3);
    expect(chapterAt(NaN, film)).toBe(-1);
    expect(chapterAt(5, planChapters([ms(30), ms(600)]))).toBe(-1);
  });
  it('places cuts inside the runtime only', () => {
    expect(cutShares(film, 4080)).toEqual([540 / 4080, 1260 / 4080, 2040 / 4080]);
    expect(cutShares(film, 1000)).toEqual([0.54]);
    expect(cutShares(film, 0)).toEqual([]);
  });
  it('cuts the line into one piece per chapter', () => {
    expect(trackPieces([], 100, 1000)).toEqual([{ from: 0, to: 1 }]);
    expect(trackPieces(planChapters([ms(0), ms(50)]), 100, 1000)).toEqual([{ from: 0, to: 0.5 }, { from: 0.5, to: 1 }]);
  });
  it('leaves no piece under 8 px', () => {
    expect(trackPieces(planChapters([ms(0), ms(5), ms(50), ms(98)]), 100, 100)).toEqual([{ from: 0, to: 0.5 }, { from: 0.5, to: 1 }]);
  });
});
