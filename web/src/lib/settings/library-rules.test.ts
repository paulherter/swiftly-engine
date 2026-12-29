import { expect, it } from 'vitest';
import { t } from '../i18n';
import { libraryTrouble } from './library-rules';

it('says that the folders of a library are gone or could not be read', () => {
  expect(libraryTrouble({ scanState: 'offline' })).toBe(t('Ordner nicht erreichbar'));
  expect(libraryTrouble({ scanState: 'failed' })).toBe(t('Einlesen fehlgeschlagen'));
  for (const scanState of ['idle', 'scanning', 'done']) expect(libraryTrouble({ scanState })).toBe('');
});
