import { expect, test } from 'vitest';
import { nowShown, wasShown } from './pictures';

test('a picture that was shown is known again, the oldest of very many is not', () => {
  expect(wasShown('a')).toBe(false);
  expect(nowShown('a')).toBe('a');
  expect(wasShown('a')).toBe(true);
  for (let i = 0; i < 4000; i++) nowShown(`x${i}`);
  expect(wasShown('a')).toBe(false);
  expect(wasShown('x3999')).toBe(true);
});
