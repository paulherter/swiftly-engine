import { expect, it, vi } from 'vitest';
import { authApi } from './auth';
import { browserName } from './browser-name';

const moz = (rest: string) => `Mozilla/5.0 (${rest}`;
it('names browser and device, so a list of devices tells them apart', () => {
  expect(browserName(moz('Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36'))).toBe('Chrome, Windows');
  expect(browserName(moz('Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0'))).toBe('Edge, Windows');
  expect(browserName(moz('Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.0 Safari/605.1.15'))).toBe('Safari, Mac');
  expect(browserName(moz('iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.0 Mobile/15E148 Safari/604.1'))).toBe('Safari, iPhone');
  expect(browserName(moz('iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/143.0 Mobile/15E148 Safari/604.1'))).toBe('Chrome, iPhone');
  expect(browserName(moz('Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Mobile Safari/537.36'))).toBe('Chrome, Android');
  expect(browserName(moz('X11; Linux x86_64; rv:146.0) Gecko/20100101 Firefox/146.0'))).toBe('Firefox, Linux');
});
it('stays "Browser" when it says nothing known', () => {
  expect(browserName('')).toBe('Browser');
  expect(browserName('curl/8')).toBe('Browser');
});
it('goes along with a sign-in', async () => {
  vi.stubGlobal('location', { href: 'http://server.test/web/' });
  vi.stubGlobal('document', { cookie: '' });
  vi.stubGlobal('navigator', { userAgent: moz('X11; Linux x86_64; rv:146.0) Gecko/20100101 Firefox/146.0') });
  const sent = vi.fn(async (_to: string, _how: RequestInit) => new Response('{}'));
  vi.stubGlobal('fetch', sent);
  await authApi.login('robin', 'x');
  expect(JSON.parse(String(sent.mock.calls[0]![1].body)).deviceName).toBe('Firefox, Linux');
  vi.unstubAllGlobals();
});
