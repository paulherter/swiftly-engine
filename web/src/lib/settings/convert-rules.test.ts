import { expect, it } from 'vitest';
import type { DeviceReport } from '../api/admin';
import { cardProblem, codecs, numbers } from './convert-rules';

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
});
it('a saved number that is not offered joins the list in its place', () => {
  expect(numbers([5, 20], 12, String).map(([n]) => n)).toEqual([5, 12, 20]);
  expect(numbers([5, 20], 5, String)).toHaveLength(2);
});
