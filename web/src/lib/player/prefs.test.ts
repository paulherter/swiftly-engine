import { describe, expect, it } from 'vitest';
import { DEFAULT_PREFS, normalizePrefs } from './prefs';
import { SUB_SCALE, readSubSize, writeSubSize } from './subsize';

describe('play prefs', () => {
  it('reads the Jellyfin user (Configuration, PascalCase)', () => {
    const p = normalizePrefs({ Id: 'u', Configuration: { SubtitleMode: 'Smart', SubtitleLanguagePreference: 'deu', AudioLanguagePreference: 'eng', PlayDefaultAudioTrack: true, EnableNextEpisodeAutoPlay: false } });
    expect(p).toEqual({ subtitleMode: 'Smart', subtitleLanguage: 'deu', audioLanguage: 'eng', playDefaultAudio: true, autoPlayNext: false });
  });
  it('reads a flat camelCase answer', () => {
    expect(normalizePrefs({ subtitleMode: 'OnlyForced', enableNextEpisodeAutoPlay: true }).subtitleMode).toBe('OnlyForced');
  });
  it('falls back to the defaults for nothing or nonsense', () => {
    expect(normalizePrefs(null)).toEqual(DEFAULT_PREFS);
    expect(normalizePrefs({ Configuration: { SubtitleMode: 'Weird', EnableNextEpisodeAutoPlay: 'yes' } })).toEqual(DEFAULT_PREFS);
  });
});

describe('subtitle size', () => {
  const mem = (v?: string) => ({ getItem: () => v ?? null, setItem: () => {} });
  it('reads the saved size or normal', () => {
    expect(readSubSize(mem('large'))).toBe('large');
    expect(readSubSize(mem('huge'))).toBe('normal');
    expect(readSubSize({ getItem: () => { throw new Error('blocked'); } })).toBe('normal');
  });
  it('survives a blocked storage on write', () => {
    expect(() => writeSubSize('small', { setItem: () => { throw new Error('blocked'); } })).not.toThrow();
    expect(SUB_SCALE.small).toBeLessThan(SUB_SCALE.normal);
    expect(SUB_SCALE.large).toBeGreaterThan(SUB_SCALE.normal);
  });
});
