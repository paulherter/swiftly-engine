import { expect, it } from 'vitest';
import { afterDays, ownStuck } from './quota';

it('takes a week for the choice of the server, and keeps any other number', () => {
  expect(ownStuck(7)).toBeNull();
  expect(ownStuck(30)).toBe(30);
  expect(afterDays(1)).toBe('After 1 day');
});
