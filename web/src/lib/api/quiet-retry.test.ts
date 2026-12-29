import { describe, expect, it } from 'vitest';
import { quietRetryMs } from './core';

describe('quietRetryMs', () => {
  it('waits and asks again for a read that met a 429, at most twice', () => {
    expect(quietRetryMs(429, 'GET', 2, 0)).toBe(2000);
    expect(quietRetryMs(429, 'GET', 0, 0)).toBe(1000);
    expect(quietRetryMs(429, 'GET', 60, 1)).toBe(4000);
    expect(quietRetryMs(429, 'GET', 1, 2)).toBeNull();
  });
  it('never repeats a write or another error', () => {
    expect(quietRetryMs(429, 'POST', 1, 0)).toBeNull();
    expect(quietRetryMs(500, 'GET', 1, 0)).toBeNull();
  });
});
