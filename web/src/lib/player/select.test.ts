import { describe, expect, it } from 'vitest';
import type { PlanStream } from '../api/types';
import { defaultAudio, defaultSubtitle, langCode, subtitleReport } from './select';
import type { SubtitleMode } from './prefs';

const a = (index: number, language: string, isDefault = false): PlanStream => ({ index, kind: 'audio', language, isDefault });
const s = (index: number, language: string, o: { isDefault?: boolean; isForced?: boolean } = {}): PlanStream => ({ index, kind: 'subtitle', language, isDefault: !!o.isDefault, isForced: o.isForced });

describe('language codes', () => {
  it('reads every spelling', () => {
    expect(langCode('deu')).toBe('de');
    expect(langCode('ger')).toBe('de');
    expect(langCode('de-DE')).toBe('de');
    expect(langCode('German')).toBe('de');
    expect(langCode('')).toBe('');
    expect(langCode(undefined)).toBe('');
  });
});

describe('audio start', () => {
  const tracks = [a(1, 'eng', true), a(2, 'deu'), a(3, 'deu', true)];
  const cases: [string, Parameters<typeof defaultAudio>[1], number | undefined][] = [
    ['no wish: the file default', { audioLanguage: '', playDefaultAudio: false }, 1],
    ['wish de: the German default-flagged one', { audioLanguage: 'de', playDefaultAudio: false }, 3],
    ['wish deu spelled as 3 letters', { audioLanguage: 'deu', playDefaultAudio: false }, 3],
    ['wish for a language the file lacks: the file default', { audioLanguage: 'fr', playDefaultAudio: false }, 1],
    ['play default track beats the wish', { audioLanguage: 'de', playDefaultAudio: true }, 1]
  ];
  it.each(cases)('%s', (_n, prefs, want) => expect(defaultAudio(tracks, prefs)).toBe(want));
  it('no default flag: the first; none: undefined', () => {
    expect(defaultAudio([a(5, 'eng'), a(6, 'jpn')], { audioLanguage: '', playDefaultAudio: false })).toBe(5);
    expect(defaultAudio([], { audioLanguage: 'de', playDefaultAudio: false })).toBeUndefined();
  });
});

describe('subtitle start', () => {
  const full = s(10, 'deu');
  const forcedDe = s(11, 'deu', { isForced: true });
  const full2 = s(12, 'eng', { isDefault: true });
  const forcedEn = s(13, 'eng', { isForced: true });
  const all = [full2, full, forcedDe, forcedEn];
  const run = (mode: SubtitleMode, lang: string, audio: string | undefined, tracks = all) => defaultSubtitle(tracks, { subtitleMode: mode, subtitleLanguage: lang }, audio);
  const cases: [string, SubtitleMode, string, string | undefined, number | null][] = [
    ['None is always off', 'None', 'de', 'eng', null],
    ['Default: default or forced, wished language first', 'Default', 'de', 'eng', 11],
    ['Default without wish: the default-flagged one', 'Default', '', 'eng', 12],
    ['OnlyForced: forced in the wished language', 'OnlyForced', 'de', 'eng', 11],
    ['OnlyForced: no forced in the wish, any forced', 'OnlyForced', 'fr', 'eng', 11],
    ['Always: full track in the wished language', 'Always', 'de', 'eng', 10],
    ['Always without a match: default-flagged track', 'Always', 'fr', 'eng', 12],
    ['Smart, foreign audio: wished language, full track', 'Smart', 'de', 'eng', 10],
    ['Smart, audio already German: only forced German', 'Smart', 'de', 'deu', 11],
    ['Smart, audio German, no forced German: off', 'Smart', 'de', 'deu', null]
  ];
  it.each(cases)('%s', (name, mode, lang, audio, want) => {
    const tracks = name.includes('no forced German') ? [full, full2, forcedEn] : all;
    expect(run(mode, lang, audio, tracks)).toBe(want);
  });
  it('nothing to show: off', () => expect(run('Always', 'de', 'eng', [])).toBeNull());
});

describe('subtitle in a progress report', () => {
  it('names the track that shows', () => {
    expect(subtitleReport(3, false)).toBe(3);
    expect(subtitleReport(0, false)).toBe(0);
  });
  it('says off only when the viewer switched them off', () => {
    expect(subtitleReport(null, true)).toBe(-1);
    expect(subtitleReport(null, false)).toBeUndefined();
  });
});
