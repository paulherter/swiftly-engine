import { describe, expect, it, vi } from 'vitest';
import { CastController, type CastHooks } from './session.svelte';
import type { CastMedia } from './rules';

// A hand-made cast.framework: only what the controller calls.
function fake(opts: { requestSession?: string | undefined; loadMedia?: string | undefined } = {}) {
  const listeners: Record<string, (e?: unknown) => void> = {};
  const player: Record<string, unknown> = { currentTime: 0, duration: 100, isPaused: false, playerState: 'PLAYING', volumeLevel: 0.7, isMuted: false };
  const loaded: unknown[] = [];
  const mediaSession = { idleReason: undefined as string | undefined };
  const session = { getCastDevice: () => ({ friendlyName: 'Küche' }), loadMedia: vi.fn(async (r: unknown) => (loaded.push(r), opts.loadMedia)), endSession: vi.fn(), getMediaSession: () => mediaSession };
  const ctx = {
    setOptions: vi.fn(),
    addEventListener: (k: string, f: (e?: unknown) => void) => (listeners[k] = f),
    requestSession: vi.fn(async () => opts.requestSession),
    getCurrentSession: () => session,
    endCurrentSession: vi.fn()
  };
  const controller = { addEventListener: (k: string, f: () => void) => (listeners[k] = f), playOrPause: vi.fn(), seek: vi.fn(), setVolumeLevel: vi.fn(), muteOrUnmute: vi.fn() };
  class MediaInfo { constructor(public contentId: string, public contentType: string) {} }
  class Track { constructor(public id: number, public type: string) {} }
  class LoadRequest { autoplay = false; currentTime = 0; activeTrackIds: number[] = []; constructor(public media: unknown) {} }
  const sdk = {
    cast: {
      framework: {
        CastContext: { getInstance: () => ctx },
        RemotePlayer: function () { return player; },
        RemotePlayerController: function () { return controller; },
        RemotePlayerEventType: { ANY_CHANGE: 'any' },
        CastContextEventType: { SESSION_STATE_CHANGED: 'ses' },
        SessionState: { SESSION_ENDED: 'ENDED' }
      }
    },
    chrome: {
      cast: {
        AutoJoinPolicy: { PAGE_SCOPED: 'page' },
        media: {
          DEFAULT_MEDIA_RECEIVER_APP_ID: 'CC1AD845',
          StreamType: { BUFFERED: 'BUFFERED', LIVE: 'LIVE' },
          TrackType: { TEXT: 'TEXT' },
          TextTrackType: { SUBTITLES: 'SUBTITLES' },
          IdleReason: { FINISHED: 'FINISHED' },
          MediaInfo,
          Track,
          LoadRequest,
          GenericMediaMetadata: function (this: object) {}
        }
      }
    }
  };
  return { sdk, ctx, session, player, controller, listeners, loaded, mediaSession };
}

const media: CastMedia = { url: 'https://nas/x.mp4', contentType: 'video/mp4', live: false, title: 'Film', startMs: 42_000, durationMs: 100_000, tracks: [{ id: 2, url: 'https://nas/s.vtt', language: 'de' }], activeTrackIds: [2] };
const hooks = (): CastHooks & { calls: unknown[][] } => {
  const calls: unknown[][] = [];
  return { calls, onProgress: (...a) => calls.push(['progress', ...a]), onEnd: (...a) => calls.push(['end', ...a]), onFinished: () => calls.push(['finished']) };
};
const make = async (f = fake()) => {
  const c = new CastController(async () => f.sdk as never);
  await c.init();
  return { c, f };
};

describe('CastController', () => {
  it('no SDK = unavailable, no button', async () => {
    const c = new CastController(async () => null);
    await c.init();
    expect(c.state.kind).toBe('unavailable');
  });
  it('init sets the default media receiver', async () => {
    const { c, f } = await make();
    expect(c.state.kind).toBe('ready');
    expect(f.ctx.setOptions).toHaveBeenCalledWith({ receiverApplicationId: 'CC1AD845', autoJoinPolicy: 'page' });
  });
  it('start loads the media at the place with its track, then casts', async () => {
    const { c, f } = await make();
    await c.start(media, hooks());
    expect(c.state).toMatchObject({ kind: 'casting', device: 'Küche', positionMs: 42_000, volume: 0.7 });
    const req = f.loaded[0] as { currentTime: number; autoplay: boolean; activeTrackIds: number[]; media: { contentId: string; tracks: { trackContentType: string }[] } };
    expect(req).toMatchObject({ currentTime: 42, autoplay: true, activeTrackIds: [2] });
    expect(req.media.contentId).toBe('https://nas/x.mp4');
    expect(req.media.tracks[0].trackContentType).toBe('text/vtt');
  });
  it('closing the device dialog is no error', async () => {
    const { c } = await make(fake({ requestSession: 'cancel' }));
    await c.start(media, hooks());
    expect(c.state.kind).toBe('ready');
  });
  it('a refused load ends the session and shows the error', async () => {
    const { c, f } = await make(fake({ loadMedia: 'LOAD_FAILED' }));
    await c.start(media, hooks());
    expect(c.state).toEqual({ kind: 'error', reason: 'failed' });
    expect(f.session.endSession).toHaveBeenCalledWith(true);
  });
  it('device values reach the state; progress goes out on a pause flip', async () => {
    const { c, f } = await make();
    const h = hooks();
    await c.start(media, h);
    f.player.currentTime = 50;
    f.player.isPaused = true;
    f.listeners.any();
    expect(c.state).toMatchObject({ positionMs: 50_000, paused: true });
    expect(h.calls).toEqual([['progress', 50_000, true]]);
    f.player.currentTime = 51;
    f.listeners.any();
    expect(h.calls).toHaveLength(1);
  });
  it('controls go to the device', async () => {
    const { c, f } = await make();
    await c.start(media, hooks());
    c.playPause();
    c.seek(9000);
    c.setVolume(2);
    c.toggleMute();
    expect(f.controller.playOrPause).toHaveBeenCalled();
    expect(f.player.currentTime).toBe(9);
    expect(f.controller.seek).toHaveBeenCalled();
    expect(f.player.volumeLevel).toBe(1);
    expect(f.controller.muteOrUnmute).toHaveBeenCalled();
  });
  it('disconnect ends the device session and hands the place back', async () => {
    const { c, f } = await make();
    const h = hooks();
    await c.start(media, h);
    f.player.currentTime = 60;
    f.listeners.any();
    c.disconnect();
    expect(f.ctx.endCurrentSession).toHaveBeenCalledWith(true);
    expect(h.calls.at(-1)).toEqual(['end', 60_000, true]);
    expect(c.state.kind).toBe('ready');
    f.listeners.ses({ sessionState: 'ENDED' });
    expect(h.calls.filter((x) => x[0] === 'end')).toHaveLength(1);
  });
  it('a lost device (ended from outside) also hands back', async () => {
    const { c, f } = await make();
    const h = hooks();
    await c.start(media, h);
    f.player.currentTime = 12;
    f.listeners.any();
    f.listeners.ses({ sessionState: 'ENDED' });
    expect(h.calls.at(-1)).toEqual(['end', 12_000, true]);
  });
  it('a finished media is told once', async () => {
    const { c, f } = await make();
    const h = hooks();
    await c.start(media, h);
    f.player.playerState = 'IDLE';
    f.mediaSession.idleReason = 'FINISHED';
    f.listeners.any();
    f.listeners.any();
    expect(h.calls.filter((x) => x[0] === 'finished')).toHaveLength(1);
  });
});
