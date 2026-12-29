import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { t } from '../i18n';
import { ApiError, call } from './core';
import { errorText } from './error-text';

const answer = (status: number, body: unknown) => vi.stubGlobal('fetch', vi.fn(async () => new Response(typeof body === 'string' ? body : JSON.stringify(body), { status })));
beforeEach(() => {
  vi.stubGlobal('location', { href: 'http://server.test/web/' });
  vi.stubGlobal('document', { cookie: '' });
});
const failure = () => call('POST', '/livetv/plan', {}).then(() => null, (e) => e as ApiError);
afterEach(() => vi.unstubAllGlobals());

it('a service the server could not reach is not a server that is away', async () => {
  answer(502, { code: 'external_failed', message: 'Radarr antwortet nicht.' });
  expect(await failure()).toMatchObject({ kind: 'server', code: 'external_failed', message: 'Radarr antwortet nicht.', status: 502 });
  answer(503, { code: 'tuner_busy', message: 'Alle Tuner belegt' });
  expect(await failure()).toMatchObject({ kind: 'server', code: 'tuner_busy' });
});
it('a media folder that is away is not a server that is away', async () => {
  answer(503, { code: 'offline', message: 'Der Medienordner ist nicht erreichbar. Prüfe, ob die Platte oder das Netzlaufwerk läuft.' });
  const e = await failure();
  expect(e).toMatchObject({ kind: 'server', code: 'offline', status: 503 });
  expect(errorText(e)).toBe(t('Der Medienordner ist nicht erreichbar. Prüfe, ob die Platte oder das Netzlaufwerk läuft.'));
});
it('a gateway without the server behind it still is', async () => {
  answer(502, '<html>Bad Gateway</html>');
  expect(await failure()).toMatchObject({ kind: 'offline' });
  answer(503, { code: 'starting', message: 'starting' });
  expect(await failure()).toMatchObject({ kind: 'offline', code: 'starting' });
});
