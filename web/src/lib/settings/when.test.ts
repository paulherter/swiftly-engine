import { describe, expect, it, vi } from 'vitest';

vi.mock('../i18n', () => ({ lang: 'de', t: (s: string, v: Record<string, unknown> = {}) => s.replace(/\{(\w+)\}/g, (_, k: string) => String(v[k])) }));
const { dayTime, since, span } = await import('./when');

describe('times in the settings', () => {
  const now = new Date(2026, 5, 17, 14, 30).getTime(); // a Wednesday
  const at = (y: number, m: number, d: number, h = 4) => new Date(y, m, d, h).getTime();
  it('names the day', () => {
    expect(dayTime(at(2026, 5, 17), now)).toBe('Heute, 04:00');
    expect(dayTime(at(2026, 5, 16, 23), now)).toBe('Gestern, 23:00');
    expect(dayTime(at(2026, 5, 15), now)).toBe('Montag, 04:00');
    expect(dayTime(at(2026, 5, 10), now)).toBe('10. Juni, 04:00');
    expect(dayTime(at(2025, 5, 10), now)).toBe('10. Juni 2025, 04:00');
    expect(dayTime(at(2026, 5, 17) / 1000, now)).toBe('Heute, 04:00');
  });
  it('says spans', () => {
    expect(since(now - 6 * 86_400_000, now)).toBe('6 Tagen');
    expect(since(now - 5 * 3_600_000, now)).toBe('5 Std.');
    expect(since(now - 4000, now)).toBe('0 Min.');
    expect([span(400), span(41_000), span(240_000), span(9_000_000)]).toEqual(['unter 1 Sek.', '41 Sek.', '4 Min.', '2,5 Std.']);
  });
});
