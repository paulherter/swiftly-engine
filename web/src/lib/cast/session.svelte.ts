// One cast session for the whole app: the browser asks the device to play an address and then only remote-controls it.
// The state is `castReduce`'s; everything that touches the Cast SDK is here, behind a handle the tests can fake.
import { castReduce, reportDue, type CastEvent, type CastMedia, type CastState } from './rules';
import { loadCastSdk, type CastSdk } from './sdk';

/** What the page that started the cast wants to hear. */
export interface CastHooks {
  /** Every 10 s and when play/pause flips, with the device's place. */
  onProgress(positionMs: number, paused: boolean): void;
  /** The session is over (disconnect, device lost): continue in the browser from here. */
  onEnd(positionMs: number, wasPlaying: boolean): void;
  /** The device played the media to its end. */
  onFinished(): void;
}

export class CastController {
  state = $state<CastState>({ kind: 'unavailable' });
  /** The SDK is being looked for: the page holds the button's place so nothing moves when it arrives. */
  pending = $state(false);
  private sdk: CastSdk | null = null;
  private hooks: CastHooks | null = null;
  private player: any; // eslint-disable-line @typescript-eslint/no-explicit-any
  private controller: any; // eslint-disable-line @typescript-eslint/no-explicit-any
  private lastReport = 0;
  private lastPaused = false;
  private lastPos = 0;
  private finished = false;

  constructor(private load: () => Promise<CastSdk | null> = () => loadCastSdk()) {}

  private dispatch(e: CastEvent) {
    this.state = castReduce(this.state, e);
  }

  /** Looks for the SDK once; no SDK, no button. */
  async init(): Promise<void> {
    if (this.sdk || this.state.kind !== 'unavailable') return;
    this.pending = true;
    const sdk = await this.load().finally(() => (this.pending = false));
    if (!sdk) return;
    const { cast, chrome } = sdk;
    const ctx = cast.framework.CastContext.getInstance();
    ctx.setOptions({ receiverApplicationId: chrome.cast.media.DEFAULT_MEDIA_RECEIVER_APP_ID, autoJoinPolicy: chrome.cast.AutoJoinPolicy.PAGE_SCOPED });
    this.player = new cast.framework.RemotePlayer();
    this.controller = new cast.framework.RemotePlayerController(this.player);
    this.controller.addEventListener(cast.framework.RemotePlayerEventType.ANY_CHANGE, () => this.sync());
    ctx.addEventListener(cast.framework.CastContextEventType.SESSION_STATE_CHANGED, (e: { sessionState: string }) => {
      if (e.sessionState === cast.framework.SessionState.SESSION_ENDED) this.ended();
    });
    this.sdk = sdk;
    this.dispatch({ type: 'sdk', ok: true });
  }

  /** Opens the browser's own device dialog, then tells the device to play `media`. */
  async start(media: CastMedia, hooks: CastHooks): Promise<void> {
    if (!this.sdk) return;
    this.dispatch({ type: 'request' });
    if (this.state.kind !== 'connecting') return;
    this.hooks = hooks;
    const ctx = this.sdk.cast.framework.CastContext.getInstance();
    const err = await ctx.requestSession().catch(() => 'error');
    // The person closed the dialog: nothing happened, back to ready.
    if (err === 'cancel' || err === 'session_error_cancel') return this.dispatch({ type: 'ended' });
    if (err) return this.fail();
    const session = ctx.getCurrentSession();
    if (!session) return this.fail();
    const loadErr = await this.request(session, media);
    if (loadErr) {
      void session.endSession(true);
      return this.fail();
    }
    this.finished = false;
    this.lastPos = media.startMs;
    this.lastPaused = false;
    this.lastReport = Date.now();
    this.dispatch({ type: 'connected', device: session.getCastDevice()?.friendlyName ?? '', positionMs: media.startMs, durationMs: media.durationMs ?? 0, volume: this.player.volumeLevel ?? 1, muted: !!this.player.isMuted });
  }

  /** Another media on the running session (the next song). */
  async loadMedia(media: CastMedia): Promise<boolean> {
    const session = this.sdk?.cast.framework.CastContext.getInstance().getCurrentSession();
    if (!session || this.state.kind !== 'casting') return false;
    this.finished = false;
    this.lastPos = media.startMs;
    const err = await this.request(session, media);
    if (err) return false;
    this.dispatch({ type: 'remote', positionMs: media.startMs, durationMs: media.durationMs ?? 0, paused: false, buffering: true });
    return true;
  }

  private request(session: any, m: CastMedia): Promise<string | undefined> { // eslint-disable-line @typescript-eslint/no-explicit-any
    const { chrome } = this.sdk!;
    const media = chrome.cast.media;
    const info = new media.MediaInfo(m.url, m.contentType);
    info.streamType = m.live ? media.StreamType.LIVE : media.StreamType.BUFFERED;
    if (m.durationMs) info.duration = m.durationMs / 1000;
    const meta = new media.GenericMediaMetadata();
    meta.title = m.title;
    if (m.subtitle) meta.subtitle = m.subtitle;
    info.metadata = meta;
    info.tracks = m.tracks.map((x) => {
      const tr = new media.Track(x.id, media.TrackType.TEXT);
      tr.trackContentId = x.url;
      tr.trackContentType = 'text/vtt';
      tr.subtype = media.TextTrackType.SUBTITLES;
      tr.name = x.name ?? '';
      tr.language = x.language ?? '';
      return tr;
    });
    const req = new media.LoadRequest(info);
    req.autoplay = true;
    req.currentTime = m.startMs / 1000;
    req.activeTrackIds = m.activeTrackIds;
    return session.loadMedia(req);
  }

  private fail() {
    this.hooks = null;
    this.dispatch({ type: 'problem', reason: 'failed' });
  }

  /** The device's values into the state, and out to the hooks. */
  private sync() {
    const s = this.state;
    const p = this.player;
    if (s.kind !== 'casting' || !p) return;
    const idle = p.playerState === 'IDLE';
    const pos = Math.round((p.currentTime ?? 0) * 1000);
    if (!idle || pos > 0) this.lastPos = pos;
    const finished = idle && this.sdk!.cast.framework.CastContext.getInstance().getCurrentSession()?.getMediaSession?.()?.idleReason === this.sdk!.chrome.cast.media.IdleReason.FINISHED;
    if (finished) {
      if (!this.finished) {
        this.finished = true;
        this.hooks?.onFinished();
      }
      return;
    }
    const paused = !!p.isPaused;
    this.dispatch({ type: 'remote', positionMs: pos, durationMs: p.duration ? Math.round(p.duration * 1000) : undefined, paused, buffering: p.playerState === 'BUFFERING', volume: p.volumeLevel, muted: !!p.isMuted });
    const now = Date.now();
    if (reportDue(this.lastReport, now, paused !== this.lastPaused)) {
      this.lastReport = now;
      this.hooks?.onProgress(pos, paused);
    }
    this.lastPaused = paused;
  }

  private ended() {
    const s = this.state;
    if (s.kind !== 'casting' && s.kind !== 'connecting') return;
    const hooks = this.hooks;
    const pos = this.lastPos;
    const wasPlaying = s.kind === 'casting' && !s.paused;
    this.hooks = null;
    this.dispatch({ type: 'ended' });
    if (hooks && s.kind === 'casting') hooks.onEnd(pos, wasPlaying);
  }

  playPause() {
    if (this.state.kind === 'casting') this.controller.playOrPause();
  }
  seek(ms: number) {
    if (this.state.kind !== 'casting') return;
    this.player.currentTime = Math.max(0, ms) / 1000;
    this.controller.seek();
    this.lastPos = Math.max(0, ms);
    this.dispatch({ type: 'remote', positionMs: Math.max(0, ms) });
  }
  setVolume(v: number) {
    if (this.state.kind !== 'casting') return;
    this.player.volumeLevel = Math.min(1, Math.max(0, v));
    this.controller.setVolumeLevel();
  }
  toggleMute() {
    if (this.state.kind === 'casting') this.controller.muteOrUnmute();
  }
  /** Ends the session on the device too (the receiver stops). */
  disconnect() {
    if (this.state.kind !== 'casting') return;
    const ctx = this.sdk!.cast.framework.CastContext.getInstance();
    const hooks = this.hooks;
    const pos = this.lastPos;
    const wasPlaying = !this.state.paused;
    this.hooks = null;
    this.dispatch({ type: 'ended' });
    ctx.endCurrentSession(true);
    hooks?.onEnd(pos, wasPlaying);
  }
  dismiss() {
    this.dispatch({ type: 'dismiss' });
  }
}

export const cast = new CastController();
