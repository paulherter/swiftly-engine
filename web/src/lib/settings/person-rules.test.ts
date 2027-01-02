import { describe, expect, it } from 'vitest';
import { ageChoices, awayChoices, awayOf, awayPatch, NOT_AWAY, clockMinutes, clockText, deviceLimits, isInvited, isLocked, librariesAfter, librariesValue, lockChoices, youthValue } from './person-rules';

describe('the lists of a person', () => {
  it('keep a saved value that is not offered', () => {
    expect(deviceLimits(9).at(-1)?.[0]).toBe(9);
    expect(deviceLimits(2)).toHaveLength(6);
    expect(awayChoices({ enableRemoteAccess: true, remoteBitrateLimit: 3_500_000 }).at(-1)).toEqual([3_500_000, '3.5 Mbit/s']);
    expect(lockChoices(7).at(-1)?.[0]).toBe(7);
    expect(lockChoices(0)).toHaveLength(4);
    expect(ageChoices('PG-13').at(-1)).toEqual(['PG-13', 'PG-13']);
    expect(ageChoices(null)).toHaveLength(6);
  });
});
describe('away from home', () => {
  it('two settings of before read as one, and only what changes is sent', () => {
    const on = { enableRemoteAccess: true, remoteBitrateLimit: 8_000_000 };
    const off = { ...on, enableRemoteAccess: false };
    expect([awayOf(on), awayOf(off)]).toEqual([8_000_000, NOT_AWAY]);
    expect(awayPatch(on, NOT_AWAY)).toEqual({ enableRemoteAccess: false });
    expect(awayPatch(off, 8_000_000)).toEqual({ enableRemoteAccess: true });
    expect(awayPatch(on, 0)).toEqual({ remoteBitrateLimit: 0 });
    expect(awayPatch(off, 0)).toEqual({ enableRemoteAccess: true, remoteBitrateLimit: 0 });
  });
});
describe('times of day', () => {
  it('read and write', () => {
    expect(clockMinutes('16:00')).toBe(960);
    expect(clockMinutes(' 8:05 ')).toBe(485);
    expect(clockMinutes('24:00')).toBe(1440);
    for (const bad of ['24:01', '25:00', '8', '8:60', '']) expect(clockMinutes(bad)).toBeUndefined();
    expect(clockText(485)).toBe('08:05');
    expect(clockText(1440)).toBe('24:00');
  });
});
describe('locked and invited', () => {
  it('a lock after wrong passwords ends by itself', () => {
    expect(isLocked({ isDisabled: false, lockedUntil: 50 }, 40)).toBe(true);
    expect(isLocked({ isDisabled: false, lockedUntil: 50 }, 60)).toBe(false);
    expect(isLocked({ isDisabled: true, lockedUntil: null }, 60)).toBe(true);
    expect(isInvited({ isAdmin: false, lastLoginAt: null })).toBe(true);
    expect(isInvited({ isAdmin: true, lastLoginAt: null })).toBe(false);
    expect(isInvited({ isAdmin: false, lastLoginAt: null, passwordMissing: true })).toBe(true);
    expect(isInvited({ isAdmin: false, lastLoginAt: null, passwordMissing: false })).toBe(false);
    // Closed by the update after they had been in, and an administrator who moved over.
    expect(isInvited({ isAdmin: false, lastLoginAt: 40, passwordMissing: true })).toBe(true);
    expect(isInvited({ isAdmin: true, lastLoginAt: null, passwordMissing: true })).toBe(true);
  });
});
describe('youth', () => {
  const none = { parentalRating: null, blockUnratedItems: [], blockedTags: [], allowedTags: [], accessSchedules: [] };
  it('names the age, else on or off, and ignores a hidden group', () => {
    expect(youthValue({ ...none, parentalRating: '12' }, [])).toMatch(/12/);
    expect(youthValue(none, ['Movie'])).toBe('Off');
    expect(youthValue({ ...none, blockUnratedItems: ['Book'] }, ['Movie'])).toBe('Off');
    expect(youthValue({ ...none, blockUnratedItems: ['Movie'] }, ['Movie'])).toBe('On');
  });
});
describe('libraries', () => {
  it('closing one keeps the hidden ones open, all open again is no restriction', () => {
    expect(librariesAfter(null, ['a', 'b', 'hidden'], 'a', false)).toEqual(['b', 'hidden']);
    expect(librariesAfter(['b', 'hidden'], ['a', 'b', 'hidden'], 'a', true)).toBeNull();
    expect(librariesValue(null, ['a', 'b'])).toBe('All');
    expect(librariesValue(['b', 'hidden'], ['a', 'b'])).toMatch(/^1 .* 2$/);
  });
});
