import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TrackRow } from '../api/music';

// A stand-in for <audio>: it plays on a clock the test moves and fires the same events.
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

vi.mock('../parts/toast', () => ({ toast: vi.fn() }));
const calls: string[] = [];
vi.mock('../api/client', () => ({
  engineUrl: (u: string) => u,
  ApiError: class extends Error {},
  v1: {
    trackPlan: vi.fn(async (id: string) => {
      calls.push(id);
      return { canPlayInBrowser: true, url: `/file/${id}`, playSessionId: `ps-${id}`, durationMs: 100_000 };
    }),
    progress: vi.fn(async () => {}),
    stop: vi.fn(async () => {}),
    putMusicQueue: vi.fn(async () => {}),
    patchMusicQueue: vi.fn(async () => {}),
    putMusicQueueKeepalive: vi.fn(),
    patchMusicQueueKeepalive: vi.fn(),
    clearMusicQueue: vi.fn(async () => {}),
    musicQueue: vi.fn(async () => ({ tracks: [] })),
    musicRadio: vi.fn(async (_seed: string, exclude: string[] = []) => (exclude.length === 0 ? [tr('g1', 'G')] : [tr('g1', 'G'), tr('g2', 'G'), tr('g3', 'G')]))
  }
}));

const tr = (id: string, album: string): TrackRow => ({ id, title: id, album: { id: album, name: album }, discNumber: 1, trackNumber: 1, durationMs: 100_000, isFavorite: false, played: false, playCount: 0 });
const flush = async () => {
  for (let i = 0; i < 6; i++) await Promise.resolve();
};

describe('music player handover', () => {
  beforeEach(() => {
    vi.resetModules();
    vi.useFakeTimers();
    calls.length = 0;
    FakeAudio.all = [];
    vi.stubGlobal('Audio', FakeAudio);
    vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} });
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('the equaliser stays out of the way: off creates no audio graph, a choice builds it once for both elements', async () => {
    const made: string[] = [];
    const node = () => ({ connect: (n: unknown) => n, disconnect() {}, gain: { value: 1, setTargetAtTime() {} }, frequency: { value: 0 }, Q: { value: 0 }, type: '' });
    class FakeCtx {
      state = 'running';
      currentTime = 0;
      destination = node();
      constructor() {
        made.push('ctx');
      }
      async resume() {}
      createGain = node;
      createBiquadFilter = node;
      createMediaElementSource() {
        made.push('source');
        return node();
      }
    }
    vi.stubGlobal('AudioContext', FakeCtx);
    const { music } = await import('./music-player.svelte');
    music.playTracks([tr('a1', 'L'), tr('a2', 'L')], 0);
    await flush();
    expect(made).toEqual([]);
    music.setEq({ preset: 'bass', custom: [0, 0, 0, 0, 0] });
    await flush();
    expect(made.filter((m) => m === 'ctx')).toHaveLength(1);
    expect(made.filter((m) => m === 'source')).toHaveLength(1);
    music.setEq({ preset: 'off', custom: [0, 0, 0, 0, 0] });
    await flush();
    expect(made.filter((m) => m === 'ctx')).toHaveLength(1);
  });

  it('a press on play answers at once, and the same press again does not start anything anew', async () => {
    const { music } = await import('./music-player.svelte');
    let here: (l: TrackRow[]) => void = () => {};
    const get = vi.fn(() => new Promise<TrackRow[]>((r) => (here = r)));
    const first = music.playWhenHere(get, { source: 'artist:x' });
    expect(music.starting('artist:x')).toBe(true);
    void music.playWhenHere(get, { source: 'artist:x' });
    void music.playWhenHere(get, { source: 'artist:x' });
    expect(get).toHaveBeenCalledTimes(1);
    here([tr('a1', 'L'), tr('a2', 'L')]);
    expect(await first).toBe('started');
    void music.playWhenHere(get, { source: 'artist:x' });
    await flush();
    void music.playWhenHere(get, { source: 'artist:x' });
    await flush();
    expect(get).toHaveBeenCalledTimes(1);
    expect(calls).toEqual(['a1']);
    expect(music.starting('artist:x')).toBe(false);
  });

  it('of two lists on their way the one pressed last plays, whichever comes first', async () => {
    const { music } = await import('./music-player.svelte');
    let slow: (l: TrackRow[]) => void = () => {};
    const one = music.playWhenHere(() => new Promise<TrackRow[]>((r) => (slow = r)), { source: 'album:1' });
    expect(await music.playWhenHere(async () => [tr('b1', 'M')], { source: 'album:2' })).toBe('started');
    slow([tr('a1', 'L')]);
    expect(await one).toBe('left');
    expect(music.now?.id).toBe('b1');
    expect(music.starting('album:1')).toBe(false);
  });

  it('a list with nothing in it says so, and one that fails does not stay busy', async () => {
    const { music } = await import('./music-player.svelte');
    expect(await music.playWhenHere(async () => [], { source: 'album:1' })).toBe('nothing');
    expect(music.starting('album:1')).toBe(false);
    await expect(music.playWhenHere(async () => Promise.reject(new Error('away')), { source: 'album:1' })).rejects.toThrow('away');
    expect(music.starting('album:1')).toBe(false);
  });

  it('a browser that refuses to play says it in words', async () => {
    const { toast } = await import('../parts/toast');
    const { music } = await import('./music-player.svelte');
    const play = vi.spyOn(FakeAudio.prototype, 'play').mockRejectedValue(Object.assign(new Error('no'), { name: 'NotAllowedError' }));
    music.playTracks([tr('a1', 'L')], 0);
    await flush();
    expect(music.status).toBe('paused');
    expect(toast).toHaveBeenCalledTimes(1);
    play.mockRestore();
  });

  it('an album goes on gapless: the next song loads on the second element and starts at the end of the first', async () => {
    const { music } = await import('./music-player.svelte');
    music.setCrossfade(8); // a fade is set, but the songs are of one album
    music.playTracks([tr('a1', 'L'), tr('a2', 'L'), tr('a3', 'L')], 0);
    await flush();
    const [first] = FakeAudio.all;
    expect(first.src).toBe('/file/a1');
    expect(music.handover).toBe('none'); // far from the end: nothing preloaded yet
    first.currentTime = 80;
    first.fire('timeupdate');
    await flush();
    expect(music.handover).toBe('ready');
    const second = FakeAudio.all[1];
    expect(second.src).toBe('/file/a2');
    expect(second.paused).toBe(true);
    // The end of the first song: the second starts, no pause between, the queue moved on.
    first.currentTime = 99;
    first.fire('timeupdate');
    vi.advanceTimersByTime(1000);
    await flush();
    expect(second.paused).toBe(false);
    expect(music.now?.id).toBe('a2');
    expect(music.status).toBe('playing');
    // The finished first element is told to stop; its late "ended" does not move the queue again.
    first.ended = true;
    first.fire('ended');
    await flush();
    expect(music.now?.id).toBe('a2');
    vi.advanceTimersByTime(1000);
    expect(music.handover).not.toBe('switching');
  });

  it('the first play report does not swallow the whole-queue save: the queue reaches the server', async () => {
    const { v1 } = await import('../api/client');
    const { music } = await import('./music-player.svelte');
    music.playTracks([tr('s1', 'L'), tr('s2', 'L')], 0);
    await flush();
    const [first] = FakeAudio.all;
    first.currentTime = 1;
    first.fire('timeupdate'); // the first progress report asks for a position-only save
    vi.advanceTimersByTime(3000);
    await flush();
    expect(v1.putMusicQueue).toHaveBeenCalledTimes(1);
    expect(v1.putMusicQueue).toHaveBeenCalledWith(expect.objectContaining({ trackIds: ['s1', 's2'] }));
  });

  it('a seek far back re-times the handover instead of firing it', async () => {
    const { music } = await import('./music-player.svelte');
    music.playTracks([tr('b1', 'M'), tr('b2', 'M')], 0);
    await flush();
    const [first] = FakeAudio.all;
    first.currentTime = 90;
    first.fire('timeupdate');
    await flush();
    expect(music.handover).toBe('ready');
    first.currentTime = 10; // seek back
    first.fire('seeked');
    vi.advanceTimersByTime(20_000);
    await flush();
    expect(music.now?.id).toBe('b1');
  });

  it('a radio whose first batch is one song asks for more at once, so Next is enabled', async () => {
    const { music } = await import('./music-player.svelte');
    const { v1 } = await import('../api/client');
    expect(await music.startRadio('genre:Polka')).toBe(true);
    await flush();
    expect(v1.musicRadio).toHaveBeenCalledTimes(2);
    expect((v1.musicRadio as ReturnType<typeof vi.fn>).mock.calls[1][1]).toEqual(['g1']);
    expect(music.queue.entries.map((e) => e.track.id)).toEqual(['g1', 'g2', 'g3']);
    expect(music.radio).toBe('genre:Polka');
  });

  it('going over to the Player half stops the song and takes the bar away; coming back shows it paused', async () => {
    const { music } = await import('./music-player.svelte');
    music.enterMusic();
    music.playTracks([tr('l1', 'L'), tr('l2', 'L')], 0);
    await flush();
    const [el] = FakeAudio.all;
    expect(music.shown).toBe(true);
    music.leaveMusic();
    await flush();
    expect(el.paused).toBe(true);
    expect(music.shown).toBe(false);
    music.enterMusic();
    expect(music.shown).toBe(true);
    expect(el.paused).toBe(true);
    await music.toggle();
    expect(el.paused).toBe(false);
  });

  it('a song that is still loading when the person leaves never starts', async () => {
    const { music } = await import('./music-player.svelte');
    music.enterMusic();
    music.playTracks([tr('m1', 'L'), tr('m2', 'L')], 0);
    music.leaveMusic(); // the plan has not arrived yet
    await flush();
    const [el] = FakeAudio.all;
    expect(el.paused).toBe(true);
    expect(el.src).toBe('');
    expect(music.status).toBe('paused');
    music.enterMusic();
    await music.toggle();
    await flush();
    expect(el.src).toBe('/file/m1');
    expect(el.paused).toBe(false);
  });

  it('after a song that failed the queue does not go on in the Player half', async () => {
    const { v1 } = await import('../api/client');
    const { music } = await import('./music-player.svelte');
    vi.mocked(v1.trackPlan).mockRejectedValueOnce(new Error('no'));
    music.enterMusic();
    music.playTracks([tr('f1', 'L'), tr('f2', 'L')], 0);
    await flush();
    expect(music.status).toBe('error');
    music.leaveMusic();
    vi.advanceTimersByTime(5000);
    await flush();
    expect(music.now?.id).toBe('f1');
    expect(music.shown).toBe(false);
    expect(FakeAudio.all.every((a) => a.paused)).toBe(true);
  });

  it('a radio that answers after the person left does not start', async () => {
    const { music } = await import('./music-player.svelte');
    music.enterMusic();
    const asked = music.startRadio('genre:Polka');
    music.leaveMusic();
    await asked;
    await flush();
    expect(FakeAudio.all.every((a) => a.paused)).toBe(true);
    expect(music.active).toBe(false);
  });

  // The place of a song survives a reload: it is saved while playing, at pause, at seek and when the page goes away.
  async function playing() {
    const { v1 } = await import('../api/client');
    const { music } = await import('./music-player.svelte');
    music.playTracks([tr('p1', 'L'), tr('p2', 'L')], 0);
    await flush();
    vi.advanceTimersByTime(2000); // the whole queue is on the server
    await flush();
    (v1.patchMusicQueue as ReturnType<typeof vi.fn>).mockClear();
    return { v1, music, el: FakeAudio.all[0] };
  }
  const lastPos = (f: unknown) => (f as ReturnType<typeof vi.fn>).mock.calls.at(-1)?.[0]?.positionMs;

  it('the place is saved every few seconds of play, not every 10 s', async () => {
    const { v1, el } = await playing();
    for (let s = 1; s <= 6; s++) {
      vi.advanceTimersByTime(1000);
      el.currentTime = s;
      el.fire('timeupdate');
    }
    await flush();
    expect(v1.patchMusicQueue).toHaveBeenCalled();
    expect(lastPos(v1.patchMusicQueue)).toBeGreaterThanOrEqual(3000);
  });

  it('pause and seek save the place at once', async () => {
    const { v1, music, el } = await playing();
    el.currentTime = 7;
    el.fire('timeupdate');
    music.pause();
    vi.advanceTimersByTime(10);
    await flush();
    expect(lastPos(v1.patchMusicQueue)).toBe(7000);
    music.seek(40_000);
    vi.advanceTimersByTime(400);
    await flush();
    expect(lastPos(v1.patchMusicQueue)).toBe(40_000);
  });

  it('pagehide sends the current place in a request that outlives the page', async () => {
    const { v1, music, el } = await playing();
    el.currentTime = 11.4;
    el.fire('timeupdate');
    music.flushNow();
    expect(lastPos(v1.patchMusicQueueKeepalive)).toBe(11_400);
  });

  it('pagehide with a queue change still waiting sends the whole queue', async () => {
    const { v1, music } = await playing();
    music.next();
    music.flushNow();
    expect(v1.putMusicQueueKeepalive).toHaveBeenCalledWith(expect.objectContaining({ trackIds: ['p1', 'p2'] }));
  });

  it('a queue that did not reach the server is sent again, not only its place', async () => {
    const { v1, music } = await playing();
    const put = v1.putMusicQueue as ReturnType<typeof vi.fn>;
    put.mockClear();
    put.mockRejectedValueOnce(new Error('offline'));
    music.playTracks([tr('n1', 'L'), tr('n2', 'L')], 0);
    await flush();
    vi.advanceTimersByTime(600);
    await flush();
    expect(put).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(20_000);
    await flush();
    expect(put).toHaveBeenCalledTimes(2);
    expect(put.mock.calls.at(-1)?.[0]).toMatchObject({ trackIds: ['n1', 'n2'] });
    // A place never goes to a queue the server does not have.
    expect(v1.patchMusicQueue).not.toHaveBeenCalled();
  });

  /** A new queue that no save brings to the server, paused. */
  async function unsent() {
    const { v1, music, el } = await playing();
    const put = v1.putMusicQueue as ReturnType<typeof vi.fn>;
    put.mockClear();
    put.mockRejectedValue(new Error('offline'));
    music.playTracks([tr('n1', 'L'), tr('n2', 'L')], 0);
    await flush();
    music.pause();
    await vi.advanceTimersByTimeAsync(20_000);
    expect(put.mock.calls.length).toBeGreaterThan(1);
    return { v1, music, el, put };
  }
  it('after ten minutes without the server the queue there counts: neither the old one nor its place is sent', async () => {
    const { v1, music, put } = await unsent();
    await vi.advanceTimersByTimeAsync(11 * 60_000);
    put.mockClear();
    put.mockResolvedValue(undefined);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(put).not.toHaveBeenCalled();
    music.seek(40_000);
    await vi.advanceTimersByTimeAsync(5000);
    music.flushNow();
    expect(put).not.toHaveBeenCalled();
    expect(v1.patchMusicQueue).not.toHaveBeenCalled();
    expect(v1.putMusicQueueKeepalive).not.toHaveBeenCalled();
    expect(v1.patchMusicQueueKeepalive).not.toHaveBeenCalled();
    // A new choice here is the newest one again.
    music.playTracks([tr('z1', 'L')], 0);
    await vi.advanceTimersByTimeAsync(2000);
    expect(put).toHaveBeenCalledWith(expect.objectContaining({ trackIds: ['z1'] }));
  });
  it('a device that slept for hours does not send its old queue when it wakes up', async () => {
    const { v1, music, put } = await unsent();
    put.mockClear();
    put.mockResolvedValue(undefined);
    vi.setSystemTime(Date.now() + 8 * 3_600_000); // the timers stood still
    music.flushNow();
    await vi.advanceTimersByTimeAsync(20_000);
    expect(put).not.toHaveBeenCalled();
    expect(v1.putMusicQueueKeepalive).not.toHaveBeenCalled();
    expect(v1.patchMusicQueueKeepalive).not.toHaveBeenCalled();
  });
  it('closed, it forgets what it was started from: the tile of it starts it anew', async () => {
    const { music } = await playing();
    music.playTracks([tr('n1', 'L')], 0, false, 'album:L');
    expect(music.source).toBe('album:L');
    music.close();
    expect(music.source).toBe('');
  });
  it('no place is sent while the whole queue is still on its way', async () => {
    const { v1, music, el } = await playing();
    let there = () => {};
    (v1.putMusicQueue as ReturnType<typeof vi.fn>).mockImplementationOnce(() => new Promise<void>((r) => (there = r)));
    music.playTracks([tr('n1', 'L'), tr('n2', 'L')], 0);
    await vi.advanceTimersByTimeAsync(600);
    el.currentTime = 7;
    el.fire('timeupdate');
    music.pause();
    await vi.advanceTimersByTimeAsync(5000);
    expect(v1.patchMusicQueue).not.toHaveBeenCalled();
    there();
    await vi.advanceTimersByTimeAsync(5000);
    expect(lastPos(v1.patchMusicQueue)).toBe(7000);
  });
});
