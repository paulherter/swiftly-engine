import { expect, it } from 'vitest';
import { readMotion } from './motion';

it('reads a time as the source writes it and as the build does', () => {
  expect(readMotion(' 180ms ease-out')).toEqual({ ms: 180, curve: 'ease-out' });
  expect(readMotion('.18s ease-out')).toEqual({ ms: 180, curve: 'ease-out' });
  expect(readMotion('0.306s linear(0, .5, 1)')).toEqual({ ms: 306, curve: 'linear(0, .5, 1)' });
  expect(readMotion('')).toEqual({ ms: 0, curve: '' });
});
