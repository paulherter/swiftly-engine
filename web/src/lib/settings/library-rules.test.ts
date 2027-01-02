import { expect, it } from 'vitest';
import { t } from '../i18n';
import { libraryDetails, libraryTrouble, nfoChoices, nfoOf, nfoPatch, PREPARED, preparedPatch, preparedWord } from './library-rules';

it('says that the folders of a library are gone or could not be read', () => {
  expect(libraryTrouble({ scanState: 'offline' })).toBe(t('Ordner nicht erreichbar'));
  expect(libraryTrouble({ scanState: 'failed' })).toBe(t('Einlesen fehlgeschlagen'));
  for (const scanState of ['idle', 'scanning', 'done']) expect(libraryTrouble({ scanState })).toBe('');
});

it('the two switches for the files with infos are one choice, and "write only" of before stays', () => {
  for (const nfoRead of [true, false]) for (const nfoWrite of [true, false]) expect(nfoPatch(nfoOf({ nfoRead, nfoWrite }))).toEqual({ nfoRead, nfoWrite });
  expect(nfoChoices({ nfoRead: true, nfoWrite: false }).map(([v]) => v)).toEqual(['read', 'both', 'off']);
  expect(nfoChoices({ nfoRead: false, nfoWrite: true }).map(([v]) => v)).toContain('write');
});

it('what is made ahead: a mixture of before is said, and only what was flipped is sent', () => {
  const o = { trickplay: true, chapterImages: false, introDetection: true };
  expect(preparedWord(o)).toBe('2 of 3');
  expect(preparedPatch(o, ['trickplay', 'introDetection'])).toEqual({});
  expect(preparedPatch(o, [...PREPARED])).toEqual({ chapterImages: true });
  expect(preparedPatch(o, [])).toEqual({ trickplay: false, introDetection: false });
});

it('watching that was off and a country of its own still count and show as set', () => {
  expect([libraryDetails({ watch: true }), libraryDetails({ watch: false, country: 'AT' })]).toEqual([[null, null], [false, 'AT']]);
});
