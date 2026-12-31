import { describe, expect, it } from 'vitest';
import { ApiError } from './core';
import { askError } from '../requests';
import { errorText } from './error-text';
import { t } from '../i18n';

describe('errorText', () => {
  it('never shows the English developer note of the server', () => {
    const busy = new ApiError('server', 'the server is busy right now, try again shortly', 'rate_limited', 5);
    expect(errorText(busy)).toBe(t('Zu viele Versuche. Warte kurz und versuch es noch mal.'));
    expect(errorText(new ApiError('server', 'tmdbId: give a TMDB or TVDB id', 'invalid_request'))).toBe(t('Das hat nicht geklappt. Versuch es noch mal.'));
    expect(errorText(new ApiError('server', 'not allowed', 'forbidden'))).toBe(t('Das darfst du nicht.'));
    expect(errorText(new ApiError('server', 'HTTP 500'))).toBe(t('Das hat nicht geklappt. Versuch es noch mal.'));
    expect(errorText(new Error('Failed to fetch'))).toBe(t('Das hat nicht geklappt. Versuch es noch mal.'));
  });
  it('lets a sentence written for people through', () => {
    expect(errorText(new ApiError('server', 'Dieser Name ist schon vergeben.', 'invalid_request'))).toBe('Dieser Name ist schon vergeben.');
  });
  it('says that somebody else asked first, not to try again', () => {
    const twice = new ApiError('server', 'request: already requested', 'invalid_request', 0, 400, null, 'E534');
    expect(errorText(twice)).toBe(t('Das ist schon angefragt.'));
    expect(askError(twice)).toBe(t('Das ist schon angefragt.'));
  });
  it('says that a name is taken', () => {
    expect(errorText(new ApiError('server', 'name: a user with this name exists', 'invalid_request'))).toBe(t('Diesen Namen gibt es schon.'));
  });
  it('says that a key is not one for TMDB', () => {
    expect(errorText(new ApiError('server', 'key: this is not a TMDB key', 'invalid_request'))).toBe(t('Das ist kein TMDB-Schlüssel.'));
  });
  it('says which service has trouble, in the language of the page', () => {
    const says = (m: string) => errorText(new ApiError('server', m, 'invalid_request'));
    expect(says('SABnzbd lehnt den Schlüssel ab.')).toBe(t('{name} lehnt den Schlüssel ab.', { name: 'SABnzbd' }));
    expect(says('Prowlarr antwortet mit Fehler 502.')).toBe(t('{name} antwortet mit Fehler {code}.', { name: 'Prowlarr', code: 502 }));
    expect(says('Der Dienst antwortet mit Fehler 500.')).toBe(t('Der Dienst antwortet mit Fehler {code}.', { code: 500 }));
  });
  it('says what is wrong with a connection', () => {
    const said = (m: string) => errorText(new ApiError('server', m, 'invalid_request'));
    expect(said('sabApiKey: enter the API key')).toBe(t('Für eine andere Adresse brauchst du auch den Schlüssel.'));
    expect(said("completeDir: the engine can not see this folder: mount SABnzbd's complete folder into it")).toBe(t('Den Ordner kann der Server nicht lesen.'));
    expect(said('prowlarrUrl: not a valid address')).toBe(t('Die Adresse beginnt mit http:// oder https://.'));
    // Every address goes through the same check, a webhook too.
    expect(said('url: this address can not be a Radarr or Sonarr')).toBe(t('Die Adresse ist nicht erlaubt'));
  });
  it('shows the sentence the server wrote for an outside service', () => {
    const tmdb = new ApiError('server', 'Die Titeldatenbank (TMDB) ist nicht eingerichtet oder antwortet nicht.', 'external_failed');
    expect(errorText(tmdb)).toBe('Die Titeldatenbank (TMDB) ist nicht eingerichtet oder antwortet nicht.');
    expect(errorText(new ApiError('server', 'an outside service failed', 'external_failed'))).toBe(t('Ein Dienst, den der Server braucht, antwortet nicht.'));
  });
  it('says no answer when offline', () => {
    expect(errorText(new ApiError('offline', 'The server did not answer.'))).toBe(t('Server antwortet nicht'));
  });
});
