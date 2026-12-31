import { describe, expect, it } from 'vitest';
import type { DeviceReport } from '../api/admin';
import { t } from '../i18n';
import { cardProblem, codecs, copyCount, forWhom, heights, numbers } from './convert-rules';

const no = { dec: 'no', enc: 'no' } as const;
it('names what a card reads and writes', () => {
  const caps: DeviceReport['caps'] = { h264: { dec: 'yes', enc: 'yes' }, hevc8: { dec: 'listed', enc: 'no' }, hevc10: no, av1: no, vp9: no };
  expect(codecs({ caps }, 'dec')).toBe('H.264, HEVC');
  expect(codecs({ caps }, 'enc')).toBe('H.264');
  expect(codecs({ caps: { ...caps, h264: no, hevc8: no } }, 'enc')).toBe('Nothing');
});
it('no card is no problem, an unknown hint is one', () => {
  expect(cardProblem(null)).toBe('');
  expect(cardProblem('no_render_node')).toBe('');
  expect(cardProblem('something_new')).not.toBe('');
  expect(cardProblem('cache_not_writable')).toContain('cache folder');
  expect(cardProblem('gpu_hung')).toContain('stopped responding');
});
it('a saved number that is not offered joins the list in its place', () => {
  expect(numbers([5, 20], 12, String).map(([n]) => n)).toEqual([5, 12, 20]);
  expect(numbers([5, 20], 5, String)).toHaveLength(2);
});

describe('the smaller copies', () => {
  const people: [string, string][] = [['a', 'Mara'], ['b', 'Jonas'], ['c', 'Oma Gerda']];
  it('names two people, counts more', () => {
    expect([[], ['b'], ['b', 'a'], ['a', 'b', 'c']].map((l) => forWhom(people, l))).toEqual([t('Niemand'), 'Jonas', 'Mara, Jonas', t('{n} Personen', { n: 3 })]);
  });
  it('counts what is finished apart from what failed', () => {
    expect(copyCount([{ state: 'ready', bytes: 5 }, { state: 'failed', bytes: 0 }, { state: 'ready', bytes: 7 }])).toEqual({ ready: 2, bytes: 12, failed: 1 });
  });
  it('names the heights', () => {
    expect(heights([1080, 720])).toMatch(/^1080p (und|and) 720p$/);
    expect(heights([720])).toBe('720p');
  });
});
