import { describe, expect, it } from 'vitest';
import { duration, progress } from './format';

describe('format', () => {
  it('duration', () => {
    expect(duration(153 * 60000)).toMatch(/2 (Std\.|h) 33 (Min\.|min)/);
    expect(duration(0)).toBe('');
  });
  it('progress', () => {
    expect(progress(500, 1000)).toBe(50);
    expect(progress(0, 1000)).toBeNull();
    expect(progress(2000, 1000)).toBe(100);
  });
});
