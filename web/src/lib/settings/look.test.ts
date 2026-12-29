import { describe, expect, it } from 'vitest';
import { lookNow, ownLook } from './look';

const none = { subtitleSize: null, subtitleColour: null, subtitleBackground: null, subtitlePosition: null };
describe('the look of the subtitles in the settings', () => {
  it('never chosen is the standard look', () => {
    expect(ownLook(none)).toBe(false);
    expect(lookNow(none).size).toBe('normal');
  });
  it('one changed field makes it an own one, the standard values do not', () => {
    expect(ownLook({ ...none, subtitleColour: 'yellow' })).toBe(true);
    expect(ownLook({ subtitleSize: 'normal', subtitleColour: 'white', subtitleBackground: true, subtitlePosition: 'bottom' })).toBe(false);
  });
});
