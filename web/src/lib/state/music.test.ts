import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { MusicSummary } from '../api/music';
import { v1 } from '../api/client';
import { features } from './features.svelte';
import { musicFlag } from './music.svelte';

const summary = (available: boolean): MusicSummary => ({ available, libraries: [], artistCount: 0, albumCount: 0, trackCount: 0 });
const ask = (available: boolean, names: string[]) => {
  features.set(names);
  features.ready = true;
  const own = vi.spyOn(v1, 'musicSummary').mockResolvedValue(summary(available));
  const rights = vi.spyOn(v1, 'musicRights').mockResolvedValue({ request: true, view: false, manage: false } as Awaited<ReturnType<typeof v1.musicRights>>);
  return { own, rights };
};

describe("one's own music and the requests", () => {
  beforeEach(() => vi.restoreAllMocks());

  it('is there without the music switch, and nobody asks for request rights then', async () => {
    const { own, rights } = ask(true, ['music-pages']);
    await musicFlag.refresh();
    expect(own).toHaveBeenCalledTimes(1);
    expect(rights).not.toHaveBeenCalled();
    expect([musicFlag.available, musicFlag.pages, musicFlag.wish, musicFlag.rights]).toEqual([true, true, false, null]);
  });
  it('brings the request rights with the switch, and loses them when it is off again', async () => {
    const { rights } = ask(true, ['music-pages', 'music-requests']);
    await musicFlag.refresh();
    expect(rights).toHaveBeenCalledTimes(1);
    expect(musicFlag.wish).toBe(true);
    ask(true, ['music-pages']);
    await musicFlag.refresh();
    expect([musicFlag.pages, musicFlag.wish, musicFlag.rights]).toEqual([true, false, null]);
  });
  it('is not there for a person without a music library', async () => {
    const { rights } = ask(false, ['music-pages', 'music-requests']);
    await musicFlag.refresh();
    expect(rights).not.toHaveBeenCalled();
    expect([musicFlag.available, musicFlag.pages, musicFlag.wish]).toEqual([false, false, false]);
  });
});
