import { beforeEach, expect, it, vi } from 'vitest';
import type { MusicHome } from '../api/music';

const musicHome = vi.hoisted(() => vi.fn<() => Promise<MusicHome>>());
vi.mock('../api/client', () => ({ v1: { musicHome } }));
import { musicHomeAhead, musicHomeSoon } from './music-home';

const home = { summary: { albumCount: 3 } } as MusicHome;
beforeEach(() => musicHome.mockReset());

it('what was asked for ahead is handed out once', async () => {
  musicHome.mockResolvedValue(home);
  musicHomeAhead();
  expect(await musicHomeSoon()).toBe(home);
  expect(musicHome).toHaveBeenCalledTimes(1);
  await musicHomeSoon();
  expect(musicHome).toHaveBeenCalledTimes(2);
});
it('what failed ahead is asked for again', async () => {
  musicHome.mockRejectedValueOnce(new Error('offline')).mockResolvedValue(home);
  musicHomeAhead();
  await Promise.resolve();
  await Promise.resolve();
  expect(await musicHomeSoon()).toBe(home);
});
