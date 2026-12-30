import { describe, expect, it } from 'vitest';
import { ApiError } from './api/core';
import { t } from './i18n';
import { subError, subMessage, subLangName, hitMeta } from './subtitles-rules';

describe('subtitle rules', () => {
  it('turns the server lines into German', () => {
    expect(subMessage('OpenSubtitles refused the API key: check it in the settings')).toBe(t('OpenSubtitles mag den Schlüssel nicht. Nimm den API-Schlüssel aus deinem Profil auf opensubtitles.com unter „API consumers“, kein Anmelde-Token.'));
    expect(subMessage('The OpenSubtitles download limit for today is used up. It renews in 3 hours.')).toBe(t('Das Limit für heute bei OpenSubtitles ist aufgebraucht. Morgen geht es wieder.'));
    expect(subMessage('something unknown')).toBe(t('Das hat nicht geklappt. Versuch es noch mal.'));
  });
  it('tells offline from refused', () => {
    expect(subError(new ApiError('offline', 'x'))).toBe(t('Keine Verbindung. Versuch es gleich noch mal.'));
    expect(subError(new ApiError('server', 'OpenSubtitles did not answer in time'))).toBe(t('OpenSubtitles antwortet nicht. Versuch es gleich noch mal.'));
    expect(subError(new Error('boom'))).toBe(t('Das hat nicht geklappt. Versuch es noch mal.'));
  });
  it('names languages', () => {
    expect(subLangName('de')).toBe('Deutsch');
    expect(subLangName('pt-BR')).toBe('PT-BR');
  });
  it('builds the meta line', () => {
    expect(hitMeta({ author: 'anna', downloads: 1200 })).toContain('anna');
    expect(hitMeta({ author: null, downloads: null })).toBe('');
  });
});
