import { describe, expect, it } from 'vitest';
import { hasPicture } from './home-rules';

describe('hasPicture', () => {
  it('asks only for pictures the API lists', () => {
    expect(hasPicture({ primary: { tag: 'a' } }, 'primary')).toBe(true);
    expect(hasPicture({ primary: { tag: 'a' } }, 'backdrop')).toBe(false);
    expect(hasPicture(undefined, 'primary')).toBe(false);
    expect(hasPicture({}, 'primary')).toBe(false);
  });
});
