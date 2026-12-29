import { describe, expect, it } from 'vitest';
import { QC_TTL_MS, forgetQc, keepQc, pollStep, readQc, resumable } from './qc-code';

const mem = () => {
  const m = new Map<string, string>();
  return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
};
const code = { code: '123456', secret: 's', startedAt: 1_000 };

describe('kept code', () => {
  it('resumes a young code without any request, drops old or broken ones', () => {
    expect(resumable(JSON.stringify(code), 2_000)).toEqual(code);
    expect(resumable(JSON.stringify(code), 1_000 + QC_TTL_MS)).toBeNull();
    expect(resumable('{"code":1}', 2_000)).toBeNull();
    expect(resumable('nope', 2_000)).toBeNull();
    expect(resumable(null, 2_000)).toBeNull();
  });
  it('a sign-out or sign-in forgets it, so the next visit never resumes it', () => {
    const s = mem();
    keepQc(code, s);
    expect(readQc(2_000, s)).toEqual(code);
    forgetQc(s);
    expect(readQc(2_000, s)).toBeNull();
  });
});

describe('poll step', () => {
  const base = { current: true, now: 0, endsAt: 1000, tabHidden: false };
  it('asks only for a live, current, visible code', () => {
    expect(pollStep(base)).toBe('ask');
    expect(pollStep({ ...base, current: false })).toBe('stop'); // left, signed in or a newer code
    expect(pollStep({ ...base, current: false, now: 5000 })).toBe('stop');
    expect(pollStep({ ...base, now: 1000 })).toBe('expire');
    expect(pollStep({ ...base, tabHidden: true })).toBe('skip');
  });
});
