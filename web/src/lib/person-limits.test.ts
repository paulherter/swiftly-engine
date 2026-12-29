import { describe, expect, it } from 'vitest';
import { lockAfter, sessionsFromText, sessionsText, wholeIn } from './person-limits';

describe('session limit field', () => {
  it('empty means no limit (0)', () => {
    expect(sessionsFromText('')).toBe(0);
    expect(sessionsFromText('  ')).toBe(0);
    expect(sessionsText(0)).toBe('');
    expect(sessionsText(3)).toBe('3');
  });
  it('takes 1 to 99 and nothing else', () => {
    expect(sessionsFromText('2')).toBe(2);
    expect(sessionsFromText('99')).toBe(99);
    expect(sessionsFromText('100')).toBeUndefined();
    expect(sessionsFromText('0')).toBeUndefined();
    expect(sessionsFromText('-1')).toBeUndefined();
    expect(sessionsFromText('1.5')).toBeUndefined();
    expect(sessionsFromText('zwei')).toBeUndefined();
  });
});

describe('lockout', () => {
  it('the server\'s -1 and 0 mean never', () => {
    expect(lockAfter(-1)).toBeNull();
    expect(lockAfter(0)).toBeNull();
    expect(lockAfter(4)).toBe(4);
  });
  it('whole numbers in range', () => {
    expect(wholeIn('5', 1, 20)).toBe(5);
    expect(wholeIn('21', 1, 20)).toBeUndefined();
  });
});
