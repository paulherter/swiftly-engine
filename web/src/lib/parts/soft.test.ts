import { expect, it } from 'vitest';
import { drawsSoft } from './soft';

it('only Linux goes without the wide blurs, Android keeps them', () => {
  expect(drawsSoft('Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0')).toBe(true);
  expect(drawsSoft('Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 Chrome/140.0 Mobile Safari/537.36')).toBe(false);
  expect(drawsSoft('Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 Version/26.0 Safari/605.1.15')).toBe(false);
});
