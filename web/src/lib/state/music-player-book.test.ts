import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { partTracks } from '../books-rules';

// Audiobook mode of the one music player: the parts are the queue, the place is saved per book, nothing is scrobbled, speed applies to books only.
class FakeAudio {
  static all: FakeAudio[] = [];
  src = '';
  preload = '';
  volume = 1;
  muted = false;
  paused = true;
  ended = false;
  duration = 100;
  currentTime = 0;
  playbackRate = 1;
  defaultPlaybackRate = 1;
  private on = new Map<string, (() => void)[]>();
  constructor() {
    FakeAudio.all.push(this);
  }
  addEventListener(n: string, f: () => void) {
    this.on.set(n, [...(this.on.get(n) ?? []), f]);
  }
  fire(n: string) {
    for (const f of this.on.get(n) ?? []) f();
  }
  removeAttribute() {
    this.src = '';
  }
  load() {}
  async play() {
    this.paused = false;
    this.fire('playing');
  }
  pause() {
    this.paused = true;
    this.fire('pause');
  }
}

const saved: { id: string; ms: number; finished: boolean; keepalive: boolean }[] = [];
const plans: string[] = [];
vi.mock('../api/client', () => ({
  engineUrl: (u: string) => u,
  ApiError: class extends Error {},
  v1: {
    trackPlan: vi.fn(async () => ({ canPlayInBrowser: true, url: '/music', playSessionId: 'ps' })),
    progress: vi.fn(async () => {}),
    stop: vi.fn(async () => {}),
    putMusicQueue: vi.fn(async () => {}),
    patchMusicQueue: vi.fn(async () => {}),
    putMusicQueueKeepalive: vi.fn(),
    patchMusicQueueKeepalive: vi.fn(),
    clearMusicQueue: vi.fn(async () => {}),
    musicQueue: vi.fn(async () => ({ tracks: [] })),
    musicRadio: vi.fn(async () => [])
  }
}));
vi.mock('../api/books', () => ({
  booksApi: {
    putProgress: vi.fn(async (id: string, ms: number, finished: boolean) => void saved.push({ id, ms, finished, keepalive: false })),
    putProgressKeepalive: vi.fn((id: string, ms: number, finished: boolean) => void saved.push({ id, ms, finished, keepalive: true }))
  }
}));

const parts = [
  { id: 'p0', index: 0, durationMs: 100_000 },
  { id: 'p1', index: 1, durationMs: 100_000 }
];
const run = { id: 'b1', title: 'Buch', author: 'A', parts, chapters: [{ title: 'Eins', startMs: 0 }, { title: 'Zwei', startMs: 60_000 }, { title: 'Drei', startMs: 150_000 }], totalMs: 200_000, urls: { p0: '/part/p0', p1: '/part/p1' } };
const flush = async () => {
  for (let i = 0; i < 8; i++) await Promise.resolve();
};

describe('music player in book mode', () => {
  beforeEach(() => {
    vi.resetModules();
    vi.useFakeTimers();
    vi.setSystemTime(1_000_000);
    saved.length = 0;
    plans.length = 0;
    FakeAudio.all = [];
    vi.stubGlobal('Audio', FakeAudio);
    vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} });
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('starts inside the right part at the right place, with the book speed, asking the book for the plan', async () => {
    const { music } = await import('./music-player.svelte');
    music.setRate(1.5);
    music.playBook(run, partTracks(run, parts), 130_000);
    await flush();
    const a = FakeAudio.all[0];
    expect(music.mode).toBe('book');
    expect(a.src).toBe('/part/p1');
    expect(a.currentTime).toBe(30);
    expect(a.playbackRate).toBe(1.5);
    expect(music.bookMs).toBe(130_000);
  });

  it('saves the place of the whole book every 3 s while playing and at once at pause, never as the music queue', async () => {
    const { music } = await import('./music-player.svelte');
    music.playBook(run, partTracks(run, parts), 0);
    await flush();
    const a = FakeAudio.all[0];
    a.currentTime = 10;
    vi.setSystemTime(1_004_000);
    a.fire('timeupdate');
    await flush();
    expect(saved.at(-1)).toMatchObject({ id: 'b1', ms: 10_000, finished: false });
    const n = saved.length;
    a.currentTime = 11;
    vi.setSystemTime(1_005_000);
    a.fire('timeupdate'); // 1 s later: too soon
    await flush();
    expect(saved).toHaveLength(n);
    a.currentTime = 12;
    a.fire('timeupdate'); // a browser fires timeupdate right before pause
    a.pause();
    vi.advanceTimersByTime(10);
    await flush();
    expect(saved.at(-1)?.ms).toBe(12_000); // pause saves at once
    const { v1 } = await import('../api/client');
    expect(v1.putMusicQueue).not.toHaveBeenCalled();
    expect(v1.patchMusicQueue).not.toHaveBeenCalled();
    expect(v1.progress).not.toHaveBeenCalled(); // no scrobble
    music.flushNow();
    expect(v1.putMusicQueueKeepalive).not.toHaveBeenCalled();
  });

  it('plus 30 s crosses into the next part; a chapter step goes to the chapter start', async () => {
    const { music } = await import('./music-player.svelte');
    music.playBook(run, partTracks(run, parts), 0);
    await flush();
    const a = FakeAudio.all[0];
    a.currentTime = 90;
    a.fire('timeupdate');
    music.skipBook(30_000); // 120 s of the book = part 2, 20 s in
    await flush();
    expect(music.now?.id).toBe('p1');
    expect(a.currentTime).toBe(20);
    expect(music.bookMs).toBe(120_000);
    music.chapterStep(1);
    await flush();
    expect(music.bookMs).toBe(150_000);
    music.chapterStep(-1); // 0 s into the chapter: the one before
    await flush();
    expect(music.bookMs).toBe(60_000);
    expect(music.now?.id).toBe('p0');
  });

  it('the end of the last part saves the book as finished', async () => {
    const { music } = await import('./music-player.svelte');
    music.playBook(run, partTracks(run, parts), 190_000);
    await flush();
    const a = FakeAudio.all[0];
    a.currentTime = 100;
    a.fire('timeupdate');
    a.ended = true;
    a.fire('ended');
    await flush();
    expect(saved.at(-1)).toMatchObject({ id: 'b1', ms: 200_000, finished: true });
  });

  it('playing music again leaves book mode: speed is 1, the book place is kept', async () => {
    const { music } = await import('./music-player.svelte');
    music.setRate(2);
    music.playBook(run, partTracks(run, parts), 20_000);
    await flush();
    const a = FakeAudio.all[0];
    a.currentTime = 25;
    music.playTracks([{ id: 't1', title: 't', discNumber: 1, trackNumber: 1, isFavorite: false, played: false, playCount: 0 }], 0);
    await flush();
    expect(saved.at(-1)).toMatchObject({ id: 'b1', ms: 20_000, keepalive: true });
    expect(music.mode).toBe('music');
    expect(music.book).toBeUndefined();
    expect(a.playbackRate).toBe(1);
  });

  it('a book takes the place of an album: the tile of the album no longer shows it as playing', async () => {
    const { music } = await import('./music-player.svelte');
    music.playTracks([{ id: 't1', title: 't', discNumber: 1, trackNumber: 1, isFavorite: false, played: false, playCount: 0 }], 0, false, 'album:L');
    await flush();
    music.playBook(run, partTracks(run, parts), 0);
    await flush();
    expect(music.source).toBe('');
  });
  it('a place that did not reach the server is sent again when the page closes', async () => {
    const { music } = await import('./music-player.svelte');
    const { booksApi } = await import('../api/books');
    music.playBook(run, partTracks(run, parts), 0);
    await flush();
    const a = FakeAudio.all[0];
    vi.mocked(booksApi.putProgress).mockRejectedValueOnce(new Error('offline'));
    a.currentTime = 12;
    a.fire('timeupdate');
    a.pause();
    vi.advanceTimersByTime(10);
    await flush();
    expect(saved.some((s) => s.ms === 12_000)).toBe(false);
    music.flushNow();
    expect(saved.at(-1)).toMatchObject({ ms: 12_000, keepalive: true });
  });

  async function heard() {
    const { music } = await import('./music-player.svelte');
    music.playBook(run, partTracks(run, parts), 190_000);
    await flush();
    const a = FakeAudio.all[0];
    a.ended = true;
    a.fire('ended');
    await flush();
    return music;
  }
  it('a finished book stays finished when the page closes', async () => {
    const music = await heard();
    vi.advanceTimersByTime(5000);
    await flush();
    music.flushNow();
    expect(saved.at(-1)).toMatchObject({ ms: 200_000, finished: true });
  });
  it('the end of a book is told again when the server was not there', async () => {
    const { booksApi } = await import('../api/books');
    vi.mocked(booksApi.putProgress).mockRejectedValueOnce(new Error('offline'));
    await heard();
    expect(saved.some((s) => s.finished)).toBe(false);
    await vi.advanceTimersByTimeAsync(20_000);
    expect(saved.at(-1)).toMatchObject({ ms: 200_000, finished: true });
  });
  it('an end that is still open is told when the page closes or something else starts', async () => {
    const { booksApi } = await import('../api/books');
    vi.mocked(booksApi.putProgress).mockRejectedValueOnce(new Error('offline'));
    const music = await heard();
    music.flushNow();
    expect(saved.at(-1)).toMatchObject({ id: 'b1', ms: 200_000, finished: true, keepalive: true });
    // Told: closing once more says nothing new.
    await vi.advanceTimersByTimeAsync(10_000);
    const n = saved.length;
    music.flushNow();
    expect(saved).toHaveLength(n);
  });
  it('an end still open is told before another book starts', async () => {
    const { booksApi } = await import('../api/books');
    vi.mocked(booksApi.putProgress).mockRejectedValueOnce(new Error('offline'));
    const music = await heard();
    music.playBook({ ...run, id: 'b2' }, partTracks(run, parts), 0);
    expect(saved.find((s) => s.finished)).toMatchObject({ id: 'b1', ms: 200_000, keepalive: true });
  });
});
