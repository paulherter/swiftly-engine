import { expect, test } from 'vitest';
import { appPlace } from './links';

const agents = {
  iphone: 'Mozilla/5.0 (iPhone; CPU iPhone OS 26_0 like Mac OS X) AppleWebKit/605.1.15 Version/26.0 Mobile/15E148 Safari/604.1',
  mac: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 Version/26.0 Safari/605.1.15',
  android: 'Mozilla/5.0 (Linux; Android 16; Pixel 10) AppleWebKit/537.36 Chrome/140.0 Mobile Safari/537.36',
  windows: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/140.0 Safari/537.36',
  linux: 'Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0'
};

test('each device is led to the shop it has, all others to the website in their language', () => {
  const to = (a: keyof typeof agents, german = false) => appPlace('player', agents[a], german).href;
  for (const a of ['iphone', 'mac'] as const) expect(to(a)).toBe('https://apps.apple.com/app/id6806824067');
  expect(to('android')).toBe('https://play.google.com/store/apps/details?id=de.paulherter.swiftly');
  for (const a of ['windows', 'linux'] as const) expect([to(a), to(a, true)]).toEqual(['https://swiftlyplayer.com/', 'https://swiftlyplayer.com/de/']);
});

test('Swiftly Music is in no shop yet: its page is shown, nothing promises a download', () => {
  for (const a of Object.values(agents)) {
    expect(appPlace('music', a, false)).toEqual({ href: 'https://swiftlyplayer.com/music/', loads: false });
    expect(appPlace('music', a, true)).toEqual({ href: 'https://swiftlyplayer.com/de/music/', loads: false });
  }
});
