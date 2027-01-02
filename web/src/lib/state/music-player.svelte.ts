// The one music player of the page. It lives outside every route, so the music keeps playing while you browse (Player: the mini player).
// Queue rules are in music-queue.ts (plain values); this file owns the <audio> element, the server-kept queue and the lock-screen controls.
import { v1, engineUrl } from '../api/client';
import { genreSeed, type TrackRow } from '../api/music';
import { refusal, trackArtist } from '../music-rules';
import * as Q from '../music-queue';
import { radioWants, radioExclude, radioFresh, RADIO_BATCH } from '../music-radio';
import { ApiError } from '../api/client';
import { errorText } from '../api/error-text';
import { t } from '../i18n';
import { toast } from '../parts/toast';
import { cast } from '../cast/session.svelte';
import { buildCastMedia, castAudioPlayable, type CastMedia, type CastProblem } from '../cast/rules';
import type { AudioPlan } from '../api/music';
import { EQ_BANDS, EQ_OFF, EQ_Q, bandsOf, cleanChoice, dbToGain, graphStep, preampDb, type EqChoice, type GraphState } from '../music-eq';
import { booksApi, type BookChapter, type BookPart } from '../api/books';
import { cleanRate, locate, nextChapterStart, overallOf, previousChapterStart, saveDue, isFinished, SKIP_MS, skipBy } from '../books-rules';
import { cleanFade, fadeCurves, fadeFor, handoverKind, HandoverScheduler, type HandoverState } from '../music-handover';

/** the column on the right: the song itself, its lyrics, what follows */
export type Side = 'song' | 'lyrics' | 'queue';
export type PlayState = 'idle' | 'loading' | 'playing' | 'paused' | 'error';
const VOL = 'swiftly.music.volume';
const SIDE = 'swiftly.music.side';
const FADE = 'swiftly.music.crossfade';
const EQ = 'swiftly.music.eq';
const RATE = 'swiftly.books.rate';
/** The next song is asked for this long before the end: its signed address stays fresh, and a long song does not hold two files in memory. */
const PRELOAD_AHEAD_SEC = 30;
const SAVE_EVERY_MS = 3000;
const KEEPALIVE_TRACKS = 1400;
/** What did not reach the server is sent again after this. */
const RETRY_MS = 5000;
/** A queue the server did not get for this long is old: what the server has counts. */
const GIVE_UP_MS = 10 * 60_000;
/** "Previous" restarts the song when it has played longer than this; before that it goes to the song before (every player does). */
export const RESTART_AFTER_MS = 3000;

function storedVolume(): number {
  try {
    const v = Number(localStorage.getItem(VOL));
    return Number.isFinite(v) && localStorage.getItem(VOL) !== null ? Math.min(1, Math.max(0, v)) : 1;
  } catch {
    return 1;
  }
}

function storedSide(): Side {
  try {
    const s = localStorage.getItem(SIDE);
    return s === 'lyrics' || s === 'queue' ? s : 'song';
  } catch {
    return 'song';
  }
}

function storedEq(): EqChoice {
  try {
    const raw = localStorage.getItem(EQ);
    return raw ? cleanChoice(JSON.parse(raw)) : EQ_OFF;
  } catch {
    return EQ_OFF;
  }
}

function storedRate(): number {
  try {
    return cleanRate(localStorage.getItem(RATE));
  } catch {
    return 1;
  }
}

/** Audiobook mode: the queue is the parts (files) of ONE book; the place is kept for the whole book. `urls`: the signed address of every part by file id. */
export interface BookRun { id: string; title: string; author?: string; parts: BookPart[]; chapters: BookChapter[]; totalMs: number; urls: Record<string, string> }

function storedFade(): number {
  try {
    return cleanFade(localStorage.getItem(FADE));
  } catch {
    return 0;
  }
}

/** The preloaded next song: its plan is fetched and its element has the audio loading. */
interface Preload {
  entryId: Q.EntryId;
  el: HTMLAudioElement;
  sessionId: string;
  durationMs: number;
}

/** A second press this soon after the first is the same press. */
const AGAIN_MS = 1500;
const keyOf = (source: string, shuffle: boolean) => `${shuffle ? 'mixed' : 'plain'} ${source}`;

class MusicPlayer {
  queue = $state<Q.Queue>(Q.emptyQueue());
  status = $state<PlayState>('idle');
  /** the sentence shown when the current song cannot be played here (the server's message) */
  problem = $state('');
  positionMs = $state(0);
  durationMs = $state(0);
  volume = $state(storedVolume());
  muted = $state(false);
  /** the full player (phone: a sheet over the page) is open */
  open = $state(false);
  /** a window too narrow for three columns: the one on the right lies over the page */
  panel = $state(false);
  /** what the column on the right shows */
  side = $state<Side>(storedSide());
  /** the queue came back from the server and is shown without playing */
  restored = $state(false);
  /** Seconds the end of a song fades into the next (0 = off); never between songs of one album. */
  crossfadeSec = $state(storedFade());
  /** The equaliser choice (kept in this browser). "off" means no audio graph exists. */
  eq = $state<EqChoice>(storedEq());
  /** The change to the next song: none, preparing (plan and audio loading), ready (loaded, waits for the end), switching (the fade runs). */
  handover = $state<HandoverState>('none');
  /** 'book' = audiobook mode: same element, queue and mini player, but the place is saved per book, not as the music queue, and no play is scrobbled. */
  mode = $state<'music' | 'book'>('music');
  /** The audiobook that is playing (set exactly while `mode` is 'book'). */
  book = $state<BookRun | undefined>();
  /** The person is in the Player half: the music waits paused and its bar is away. Playing a song brings it back. */
  away = $state(true);
  /** Playback speed of audiobooks (music always plays at 1). */
  rate = $state(storedRate());
  private bookSaved = { at: 0, ms: -1 };
  /** where a book that was heard to the end rests; -1: it does not */
  private bookRest = -1;
  /** the server was not told yet that the book is over */
  private endOpen = false;

  private audio: HTMLAudioElement | undefined;
  /** The second element: it loads the next song while the first plays. The two swap roles at each handover. */
  private spare: HTMLAudioElement | undefined;
  private preload: Preload | undefined;
  private ctx: AudioContext | undefined;
  private gains = new Map<HTMLAudioElement, GainNode>();
  /** The equaliser chain both elements share: input gain (preamp), five filters, then the speakers. Built on first use. */
  private eqGraph: GraphState = 'none';
  private eqIn: GainNode | undefined;
  private eqFilters: BiquadFilterNode[] = [];
  private fadeEnd: ReturnType<typeof setTimeout> | undefined;
  private fading: HTMLAudioElement | undefined;
  /** The seed (track, album or artist id) of a running radio: the queue fills up by itself while it is set. */
  radio = $state<string | null>(null);
  private radioBusy = false;
  /** The song plays on a cast device: the browser only remote-controls it (the local element stays paused). */
  castOn = $state(false);
  private readonly scheduler = new HandoverScheduler(() => void this.switchNow());
  private token = 0;
  /** Counts the times the Music half was left: a list that arrives later belongs to an earlier visit and does not play. */
  private left = 0;
  private sessionId = '';
  private lastReport = 0;
  private lastSave = 0;
  private fullPending = false;
  /** when the queue was last changed here */
  private changedAt = 0;
  /** whole-queue saves that are on their way */
  private putting = 0;
  /** the last whole-queue save did not get there */
  private lost = false;
  /** the server's queue is another one, see `isApart` */
  private apart = false;
  private saveTimer: ReturnType<typeof setTimeout> | undefined;

  constructor() {
    // The device's place and play state flow into this player's fields while a song is cast.
    $effect.root(() => {
      $effect(() => {
        void cast.state;
        this.syncFromCast();
      });
    });
  }

  /** The page the queue was started from ("playlist:…", "artist:…", "liked"): its row in the library is marked. Unknown after a reload. */
  source = $state('');
  get now(): TrackRow | undefined {
    return Q.current(this.queue)?.track;
  }
  get active(): boolean {
    return this.queue.entries.length > 0;
  }
  /** The mini player is on the page: music in its own half, an audiobook everywhere. */
  get shown(): boolean {
    return this.active && (this.book !== undefined || !this.away);
  }
  /** The place in the whole audiobook (all parts), 0 outside book mode. */
  get bookMs(): number {
    const b = this.book;
    return b ? overallOf(b.parts, Math.max(0, b.parts.findIndex((p) => p.id === this.now?.id)), this.positionMs) : 0;
  }
  get playing(): boolean {
    return this.status === 'playing' || this.status === 'loading';
  }

  private el(): HTMLAudioElement {
    if (this.audio) return this.audio;
    this.audio = this.makeEl();
    return this.audio;
  }

  /** An element whose events count only while it is the one playing (the spare one loads quietly). */
  private makeEl(): HTMLAudioElement {
    const a = new Audio();
    a.preload = 'auto';
    a.volume = this.volume;
    a.muted = this.muted;
    this.applyRate(a);
    if (this.eqGraph === 'ready') this.gainOf(a);
    const mine = () => a === this.audio;
    a.addEventListener('timeupdate', () => {
      if (!mine()) return;
      this.positionMs = Math.round(a.currentTime * 1000);
      this.report(false);
      // the place is kept every few seconds of play, not tied to the 10 s play report (a reload at 10-12 s came back ~10 s behind)
      if (Date.now() - this.lastSave >= SAVE_EVERY_MS && !this.fullPending) void this.save(false);
      this.arm();
    });
    a.addEventListener('seeked', () => mine() && this.arm());
    a.addEventListener('durationchange', () => {
      if (!mine() || !Number.isFinite(a.duration)) return;
      this.durationMs = Math.round(a.duration * 1000);
      this.arm();
    });
    a.addEventListener('playing', () => {
      if (!mine()) return;
      this.status = 'playing';
      this.arm();
    });
    a.addEventListener('pause', () => {
      if (!mine() || this.castOn) return;
      if (!a.ended && this.status !== 'loading' && this.status !== 'error') this.status = 'paused';
      this.report(true);
      this.scheduleSave(false, 0);
    });
    a.addEventListener('ended', () => mine() && void this.ended());
    a.addEventListener('error', () => {
      if (!mine() || !a.src) return;
      this.status = 'error';
      this.problem = t('Das Lied lässt sich gerade nicht laden.');
    });
    return a;
  }

  // --- the next song: loaded early, started at the end (gapless), or faded in (crossfade) ---------------

  /** How the running song hands over to the next one (`none` when nothing follows or repeat-one holds the song). */
  private kind() {
    const next = Q.repeatsCurrent(this.queue) ? undefined : Q.nextEntry(this.queue)?.track;
    return handoverKind(this.now, next, this.crossfadeSec);
  }

  /** (Re)times the handover from the element's real clock; called at each time update and seek. */
  private arm(): void {
    const a = this.audio;
    if (!a || a.paused) return;
    const durationSec = Number.isFinite(a.duration) && a.duration > 0 ? a.duration : this.durationMs / 1000;
    if (this.handover === 'none') {
      if (durationSec > 0 && durationSec - a.currentTime <= PRELOAD_AHEAD_SEC) void this.prepareNext();
      return;
    }
    if (this.handover !== 'ready') return;
    const kind = this.kind();
    const fade = kind === 'crossfade' ? fadeFor(this.crossfadeSec, durationSec, this.preload ? this.preload.durationMs / 1000 : undefined) : 0;
    this.scheduler.update({ kind, durationSec, currentSec: a.currentTime, fadeSec: fade, rate: a.playbackRate });
  }

  /** The plan of a file: a music track, or a part of the audiobook in book mode (its signed address came with the book). */
  private planOf(id: string, startMs: number): Promise<AudioPlan> {
    const b = this.book;
    if (b) return Promise.resolve({ canPlayInBrowser: !!b.urls[id], url: b.urls[id], playSessionId: '', durationMs: b.parts.find((p) => p.id === id)?.durationMs } as AudioPlan);
    return v1.trackPlan(id, startMs);
  }
  private applyRate(a: HTMLAudioElement): void {
    const r = this.book ? this.rate : 1;
    a.defaultPlaybackRate = r;
    a.playbackRate = r;
  }
  /** Asks for the plan of the next song and lets the spare element load it. A song the browser cannot play is left to the normal path. */
  private async prepareNext(): Promise<void> {
    if (this.handover !== 'none') return;
    const next = Q.repeatsCurrent(this.queue) ? undefined : Q.nextEntry(this.queue);
    if (!next || this.kind() === 'none') return;
    const mine = this.token;
    this.handover = 'preparing';
    try {
      const plan = await this.planOf(next.track.id, 0);
      if (mine !== this.token || this.handover !== 'preparing' || Q.nextEntry(this.queue)?.id !== next.id) return;
      if (!plan.canPlayInBrowser || !plan.url) return void this.dropPreload();
      const el = (this.spare ??= this.makeEl());
      el.src = engineUrl(plan.url);
      this.applyRate(el);
      el.load();
      this.preload = { entryId: next.id, el, sessionId: plan.playSessionId, durationMs: plan.durationMs ?? next.track.durationMs ?? 0 };
      this.handover = 'ready';
      this.arm();
    } catch {
      if (mine === this.token) this.dropPreload();
    }
  }

  /** The loaded next song is no longer the right one (queue changed, another song chosen): forget it. */
  private dropPreload(): void {
    this.scheduler.reset();
    if (this.handover === 'switching') return;
    if (this.preload) {
      this.preload.el.removeAttribute('src');
      this.preload.el.load();
    }
    this.preload = undefined;
    this.handover = 'none';
  }

  /** The queue changed under the running song: the next song may be another one. */
  private queueChanged(): void {
    this.scheduleSave(true);
    if (this.handover === 'switching') return;
    const keep = this.preload && Q.nextEntry(this.queue)?.id === this.preload.entryId && this.kind() !== 'none';
    if (keep) return this.arm();
    this.dropPreload();
    if (this.status === 'playing') this.arm();
  }

  /** Web Audio gain of an element; made only when a fade is needed (without it the element plays plain). */
  private gainOf(a: HTMLAudioElement): GainNode | undefined {
    const known = this.gains.get(a);
    if (known) return known;
    try {
      this.ctx ??= new AudioContext();
      const g = this.ctx.createGain();
      this.ctx.createMediaElementSource(a).connect(g).connect(this.eqIn ?? this.ctx.destination);
      this.gains.set(a, g);
      return g;
    } catch {
      return undefined;
    }
  }

  /** The equaliser follows the choice: builds the shared chain the first time it changes the sound, later only moves the filters. */
  private async applyEq(): Promise<void> {
    const step = graphStep(this.eqGraph, this.eq);
    if (step === 'nothing') return;
    if (step === 'build') {
      try {
        this.ctx ??= new AudioContext();
        // A suspended context is silent: wire nothing until it runs (the next tap on play tries again).
        await this.ctx.resume();
        if (this.ctx.state !== 'running' || this.eqGraph !== 'none') return;
        const input = this.ctx.createGain();
        const filters = EQ_BANDS.map((b) => {
          const f = this.ctx!.createBiquadFilter();
          f.type = b.type;
          f.frequency.value = b.hz;
          if (b.type === 'peaking') f.Q.value = EQ_Q;
          return f;
        });
        const chain: AudioNode[] = [input, ...filters, this.ctx.destination];
        for (let i = 0; i < chain.length - 1; i++) chain[i].connect(chain[i + 1]);
        this.eqIn = input;
        this.eqFilters = filters;
        this.eqGraph = 'ready';
        this.setEqValues(true);
        for (const a of [this.audio, this.spare]) if (a) this.rewire(a);
      } catch {
        this.eqGraph = 'failed';
        this.eqIn = undefined;
      }
      return;
    }
    this.setEqValues(false);
  }

  /** Sends an element through the shared chain (a gain it already has moves over from the speakers; else one is made). */
  private rewire(a: HTMLAudioElement): void {
    const g = this.gains.get(a);
    if (g && this.eqIn) {
      g.disconnect();
      g.connect(this.eqIn);
    } else this.gainOf(a);
  }

  /** Moves the filters to the choice; a short ramp, so a change never clicks. */
  private setEqValues(now: boolean): void {
    if (!this.ctx || !this.eqIn) return;
    const bands = bandsOf(this.eq);
    const at = this.ctx.currentTime;
    const ramp = (p: AudioParam, v: number) => (now ? ((p.value = v), undefined) : p.setTargetAtTime(v, at, 0.03));
    this.eqFilters.forEach((f, i) => ramp(f.gain, bands[i] ?? 0));
    ramp(this.eqIn.gain, dbToGain(preampDb(bands)));
  }

  setEq(next: EqChoice): void {
    this.eq = cleanChoice(next);
    try {
      localStorage.setItem(EQ, JSON.stringify(this.eq));
    } catch {
      /* no storage: off again next time */
    }
    void this.applyEq();
  }

  /** The end of the running song: the loaded next song takes over (fade or not). Without a loaded one, the normal path follows. */
  private async switchNow(): Promise<void> {
    const pre = this.preload;
    const old = this.audio;
    const n = Q.advance(this.queue);
    if (this.handover !== 'ready' || !pre || !old || !n || n.entries[n.position ?? -1]?.id !== pre.entryId) return;
    const fadeSec = this.kind() === 'crossfade' ? fadeFor(this.crossfadeSec, old.duration, pre.durationMs / 1000) : 0;
    const gOld = fadeSec > 0 ? this.gainOf(old) : undefined;
    const gNew = fadeSec > 0 ? this.gainOf(pre.el) : undefined;
    this.handover = 'switching';
    this.token++;
    this.report(true, true);
    this.queue = n;
    this.audio = pre.el;
    this.spare = old;
    this.preload = undefined;
    this.sessionId = pre.sessionId;
    this.positionMs = 0;
    this.durationMs = pre.durationMs;
    this.problem = '';
    this.scheduler.reset();
    this.mediaSession();
    this.scheduleSave(true);
    try {
      if (gOld && gNew && this.ctx) {
        await this.ctx.resume();
        const c = fadeCurves();
        const at = this.ctx.currentTime;
        gOld.gain.cancelScheduledValues(at);
        gNew.gain.cancelScheduledValues(at);
        gOld.gain.setValueCurveAtTime(c.out, at, fadeSec);
        gNew.gain.setValueCurveAtTime(c.in, at, fadeSec);
        this.fadeEnd = setTimeout(() => this.finishFade(), fadeSec * 1000 + 100);
      } else {
        // Gapless: the old one is at its last moments and ends by itself.
        this.fadeEnd = setTimeout(() => this.finishFade(), 400);
      }
      this.fading = old;
      await pre.el.play();
      this.status = 'playing';
    } catch {
      this.finishFade();
      // The browser refused the start (it wants a tap): the song waits, paused.
      this.status = 'paused';
    }
  }

  /** The fade is over (or was cut short by a pause, seek or skip): the outgoing element stops, both gains rest at full. */
  private finishFade(): void {
    clearTimeout(this.fadeEnd);
    this.fadeEnd = undefined;
    const old = this.fading;
    this.fading = undefined;
    if (old && old !== this.audio) {
      old.pause();
      old.removeAttribute('src');
      old.load();
    }
    for (const g of this.gains.values()) {
      g.gain.cancelScheduledValues(0);
      g.gain.value = 1;
    }
    if (this.handover === 'switching') this.handover = 'none';
    this.arm();
  }

  // --- starting things ---------------------------------------------------------------------------------

  /** Replace the queue with `tracks` and play from `start`. `shuffle` plays them in random order. */
  playTracks(tracks: TrackRow[], start: number | undefined = 0, shuffle = false, source = ''): void {
    if (tracks.length === 0) return;
    this.started++;
    this.source = source;
    this.leaveBook();
    this.radio = null;
    this.queue = Q.setQueue(this.queue, tracks, start, shuffle);
    this.restored = false;
    void this.loadCurrent(0, true);
    this.scheduleSave(true);
  }
  // --- audiobook mode ----------------------------------------------------------------------------------

  /** Plays an audiobook from a place of the whole book (the parts become the queue). Replaces what plays; the stored music queue is left alone. */
  playBook(run: BookRun, tracks: TrackRow[], startMs: number): void {
    if (tracks.length === 0) return;
    this.saveBook(true, false);
    this.radio = null;
    this.book = run;
    this.mode = 'book';
    this.bookSaved = { at: 0, ms: -1 };
    this.bookRest = -1;
    const at = locate(run.parts, startMs);
    this.source = '';
    this.queue = Q.setQueue(this.queue, tracks, at.part, false);
    this.restored = false;
    void this.loadCurrent(at.offsetMs, true);
  }
  /** Goes to a place of the whole book: in this part, or in another one (that file is loaded). */
  seekBook(ms: number): void {
    const b = this.book;
    if (!b) return;
    const at = locate(b.parts, skipBy(ms, 0, b.totalMs));
    const entry = this.queue.entries[at.part];
    if (!entry) return;
    if (entry.id === Q.current(this.queue)?.id) return this.seek(at.offsetMs);
    const q = Q.jumpTo(this.queue, entry.id);
    if (!q) return;
    this.queue = q;
    void this.loadCurrent(at.offsetMs, true);
  }
  skipBook(deltaMs: number = SKIP_MS): void {
    if (this.book) this.seekBook(skipBy(this.bookMs, deltaMs, this.book.totalMs));
  }
  /** Chapter forward (1) or back (-1); back restarts the chapter first. */
  chapterStep(dir: 1 | -1): void {
    const b = this.book;
    if (!b) return;
    const to = dir === 1 ? nextChapterStart(b.chapters, this.bookMs) : previousChapterStart(b.chapters, this.bookMs);
    if (to !== undefined) this.seekBook(to);
  }
  setRate(r: number): void {
    this.rate = cleanRate(r);
    for (const a of [this.audio, this.spare]) if (a) this.applyRate(a);
    try {
      localStorage.setItem(RATE, String(this.rate));
    } catch {
      /* no storage: 1x again next time */
    }
  }
  /** Back to plain music: the speed is 1 again. */
  private leaveBook(): void {
    if (!this.book) return;
    this.saveBook(true, false);
    this.book = undefined;
    this.mode = 'music';
    for (const a of [this.audio, this.spare]) if (a) this.applyRate(a);
  }
  /** Sends the place of the whole book: every few seconds while playing, at once at pause, at the end and when the page closes. */
  private saveBook(keepalive: boolean, finished: boolean): void {
    const b = this.book;
    if (!b) return;
    const now = Date.now();
    this.lastSave = now;
    const ms = finished ? b.totalMs : this.bookMs;
    const playing = this.status === 'playing';
    // Heard to the end, and nobody played or moved since: the player only rests at the start of the last part.
    if (!finished && !playing && ms === this.bookRest) {
      if (keepalive && this.endOpen) booksApi.putProgressKeepalive(b.id, b.totalMs, true);
      return;
    }
    this.bookRest = -1;
    this.endOpen = finished;
    const force = keepalive || finished || !playing;
    if (!saveDue({ now, lastAt: this.bookSaved.at, lastMs: this.bookSaved.ms, ms, force })) return;
    const was = this.bookSaved;
    const sent = { at: now, ms };
    this.bookSaved = sent;
    const done = finished || isFinished(ms, b.totalMs);
    if (keepalive) return booksApi.putProgressKeepalive(b.id, ms, done);
    const send = (left: number): void =>
      void booksApi.putProgress(b.id, ms, done).then(
        () => {
          if (this.bookSaved === sent) this.endOpen = false;
        },
        () => {
          // Not told: the place is due again. The end has no later place that would tell it, so it goes out once more.
          if (this.bookSaved !== sent) return;
          if (finished && left > 0) setTimeout(() => this.bookSaved === sent && send(left - 1), RETRY_MS);
          else this.bookSaved = was;
        }
      );
    send(60);
  }

  /** The list somebody pressed play on, until its first song plays. */
  private coming = $state.raw<{ key: string } | null>(null);
  /** The press that was answered last: pressed again in the same breath it means the same thing. */
  private pressed = { key: '', at: 0 };
  /** Whether a press on play of this list is being answered. */
  starting(source: string, shuffle = false): boolean {
    const key = keyOf(source, shuffle);
    return this.coming?.key === key || (this.status === 'loading' && this.source === source && this.pressed.key === key && this.queue.position === 0);
  }
  /** Plays a list that is still on its way, unless the person has gone to the Player half or to another list by then. The same press
   *  again while it is on its way, or right after, changes nothing. */
  async playWhenHere(get: () => Promise<TrackRow[]>, { source = '', shuffle = false }: { source?: string; shuffle?: boolean } = {}): Promise<'started' | 'nothing' | 'left'> {
    const key = keyOf(source, shuffle);
    if (this.starting(source, shuffle) || (this.source === source && this.pressed.key === key && Date.now() - this.pressed.at < AGAIN_MS && this.active)) return 'left';
    const me = (this.coming = { key });
    const [left, started] = [this.left, this.started];
    this.unlock();
    try {
      const tracks = await get();
      if (me !== this.coming || left !== this.left || started !== this.started) return 'left';
      if (!tracks.length) return 'nothing';
      this.pressed = { key, at: Date.now() };
      if (shuffle) this.shuffleTracks(tracks, source);
      else this.playTracks(tracks, 0, false, source);
      return 'started';
    } finally {
      if (me === this.coming) this.coming = null;
    }
  }
  /** Safari lets an element play later only if it was touched while the finger was down. */
  private unlock(): void {
    const a = this.el();
    if (!a.src && !this.castOn) a.load();
    void this.ctx?.resume();
  }

  /** Counts the lists that were started: what belongs to one of them does not land behind the next. */
  private started = 0;
  /** The songs behind the list that has just started; they join the queue when they are here. Somebody who chose something else or
   *  emptied the queue meanwhile does not get them. */
  async followWith(rest: Promise<TrackRow[]>): Promise<void> {
    const of = this.started;
    const tracks = await rest;
    if (of !== this.started || !this.active || tracks.length === 0) return;
    const mixed = this.queue.shuffled;
    if (mixed) this.queue = Q.setShuffle(this.queue, false);
    this.queue = Q.addToEnd(this.queue, tracks);
    if (mixed) this.queue = Q.setShuffle(this.queue, true);
    this.queueChanged();
  }

  /** Starts a radio from a track, album or artist of the person's own library; it asks for more when the queue runs low. */
  async startRadio(seed: string): Promise<boolean> {
    const left = this.left;
    const first = await v1.musicRadio(seed, [], RADIO_BATCH);
    if (first.length === 0) return false;
    if (left !== this.left) return true;
    this.playTracks(first, 0, false);
    this.radio = seed;
    // The first load ran before the radio was set: a short first batch (a genre of one song) still has to refill.
    this.topUpRadio();
    return true;
  }
  /** Starts a radio of one genre of the person's library. */
  startGenreRadio(genre: string): Promise<boolean> {
    return this.startRadio(genreSeed(genre));
  }
  /** While a radio runs and few songs are left, adds a fresh batch (never a song of the last queue). A failure leaves the queue as it is. */
  private topUpRadio(): void {
    const seed = this.radio;
    if (!seed || !radioWants(this.queue, this.radioBusy)) return;
    this.radioBusy = true;
    v1.musicRadio(seed, radioExclude(this.queue), RADIO_BATCH).then(
      (got) => {
        this.radioBusy = false;
        if (this.radio !== seed) return;
        const fresh = radioFresh(this.queue, got);
        if (fresh.length > 0) this.addToQueue(fresh);
        else this.radio = null;
      },
      () => {
        this.radioBusy = false;
      }
    );
  }
  shuffleTracks(tracks: TrackRow[], source = ''): void {
    this.radio = null;
    this.playTracks(tracks, undefined, true, source);
  }
  playNext(tracks: TrackRow[]): void {
    const idle = !this.active;
    this.queue = Q.playNext(this.queue, tracks);
    if (idle) void this.loadCurrent(0, true);
    this.queueChanged();
  }
  addToQueue(tracks: TrackRow[]): void {
    const idle = !this.active;
    this.queue = Q.addToEnd(this.queue, tracks);
    if (idle) void this.loadCurrent(0, true);
    this.queueChanged();
  }

  // --- the running song --------------------------------------------------------------------------------

  /** Asks the server for the audio plan of the current song and plays it. A song the browser cannot play says why; the queue goes on. */
  private async loadCurrent(startMs: number, autoplay: boolean): Promise<void> {
    const tr = this.now;
    const a = this.el();
    const mine = ++this.token;
    if (autoplay && !this.book) this.away = false;
    this.topUpRadio();
    this.finishFade();
    this.dropPreload();
    this.stopReport();
    if (!tr) {
      a.removeAttribute('src');
      a.load();
      this.status = 'idle';
      return;
    }
    this.status = 'loading';
    this.problem = '';
    this.positionMs = startMs;
    this.durationMs = tr.durationMs ?? 0;
    this.mediaSession();
    try {
      const plan = await this.planOf(tr.id, startMs);
      if (mine !== this.token) return;
      if (!plan.canPlayInBrowser || !plan.url) {
        this.fail(refusal(plan, tr), autoplay);
        return;
      }
      this.sessionId = plan.playSessionId;
      if (this.castOn) {
        const m = this.castMedia(tr, plan, startMs);
        if ('problem' in m || !(await cast.loadMedia(m))) return this.fail(t('Das kann dein Cast-Gerät nicht abspielen.'), autoplay);
        if (mine !== this.token) return;
        this.status = 'loading';
        return;
      }
      // A stored equaliser choice builds its chain now (a tap on play is what lets the browser start audio).
      if (this.eqGraph === 'none') await this.applyEq();
      if (mine !== this.token) return;
      a.src = engineUrl(plan.url);
      this.applyRate(a);
      if (startMs > 0) a.currentTime = startMs / 1000;
      if (autoplay) {
        try {
          await a.play();
        } catch (e) {
          if (mine !== this.token) return;
          // The browser wants a tap first (autoplay rule): the song waits, paused.
          if ((e as DOMException).name !== 'NotAllowedError') throw e;
          this.status = 'paused';
          void toast(t('Dein Browser wartet: Drück noch einmal auf Abspielen'), 'warn');
        }
      } else this.status = 'paused';
    } catch (e) {
      if (mine !== this.token) return;
      this.fail(e instanceof ApiError ? errorText(e) : t('Das Lied lässt sich gerade nicht laden.'), autoplay);
    }
  }

  // --- cast ---------------------------------------------------------------------------------------------

  private castMedia(tr: TrackRow, plan: AudioPlan, startMs: number): CastMedia | { problem: 'unreachable' } {
    return buildCastMedia({
      playable: { ok: true, contentType: plan.mime || 'audio/mpeg' },
      url: plan.url ?? '',
      title: tr.title,
      subtitle: trackArtist(tr),
      startMs,
      durationMs: plan.durationMs ?? tr.durationMs ?? undefined,
      toAbsolute: engineUrl
    });
  }

  /** Hands the running song to a cast device (the browser's device dialog opens). Returns what went wrong, if anything. */
  async castStart(): Promise<CastProblem | null> {
    const tr = this.now;
    if (!tr || this.castOn) return null;
    const startMs = this.positionMs;
    let plan: AudioPlan;
    try {
      plan = await v1.trackPlan(tr.id, startMs);
    } catch {
      return 'failed';
    }
    if (!castAudioPlayable(plan)) return 'unplayable';
    const m = this.castMedia(tr, plan, startMs);
    if ('problem' in m) return m.problem;
    this.audio?.pause();
    this.sessionId = plan.playSessionId;
    this.castOn = true;
    await cast.start(m, {
      onProgress: (pos, paused) => {
        if (this.sessionId) void v1.progress(this.sessionId, pos, paused).catch(() => {});
      },
      onEnd: (pos, wasPlaying) => {
        if (!this.castOn) return;
        this.castOn = false;
        this.positionMs = pos;
        this.status = 'paused';
        this.restored = true;
        if (wasPlaying) void this.toggle();
      },
      onFinished: () => void this.ended()
    });
    if (cast.state.kind !== 'casting') {
      this.castOn = false;
      return cast.state.kind === 'error' ? 'failed' : null;
    }
    this.status = 'playing';
    return null;
  }

  /** The device's place, play state and length into the player's own fields (the bar and Now Playing read them). */
  syncFromCast(): void {
    const s = cast.state;
    if (!this.castOn || s.kind !== 'casting') return;
    this.positionMs = s.positionMs;
    if (s.durationMs) this.durationMs = s.durationMs;
    this.status = s.buffering ? 'loading' : s.paused ? 'paused' : 'playing';
  }

  /** The song cannot play: show why, and when the queue was running, move on to the next one. */
  private fail(message: string, moveOn: boolean) {
    this.status = 'error';
    this.problem = message;
    if (moveOn && Q.nextEntry(this.queue) && !Q.repeatsCurrent(this.queue)) {
      const mine = this.token;
      // Long enough to read the reason, then the queue goes on.
      setTimeout(() => {
        if (mine !== this.token) return;
        const n = Q.advance(this.queue);
        if (!n) return;
        this.queue = n;
        void this.loadCurrent(0, true);
      }, 1800);
    }
  }

  async toggle(): Promise<void> {
    this.away = false;
    if (this.castOn) return void cast.playPause();
    const a = this.el();
    if (this.status === 'idle' || (this.status === 'error' && !a.src)) return void (await this.loadCurrent(this.positionMs, true));
    if (this.restored || !a.src) {
      this.restored = false;
      return void (await this.loadCurrent(this.positionMs, true));
    }
    if (a.paused) {
      void this.ctx?.resume();
      try {
        await a.play();
      } catch {
        /* needs a tap: the next tap is this one */
      }
    } else a.pause();
  }
  pause(): void {
    if (this.castOn) return void (cast.state.kind === 'casting' && !cast.state.paused && cast.playPause());
    if (this.handover === 'switching') this.finishFade();
    this.audio?.pause();
  }

  /** The Music half is open again: the bar returns, still paused. */
  enterMusic(): void {
    this.away = false;
  }
  /** The person went to the Player half: the music stops, also a song that is only just loading. An audiobook goes on. */
  leaveMusic(): void {
    this.left++;
    if (this.book) return;
    this.away = true;
    this.open = false;
    if (!this.castOn) {
      // Nothing that still arrives may start a song: not the plan of this one, not the step on after a song that failed.
      this.token++;
      this.dropPreload();
      if (this.status === 'loading' || this.status === 'error') {
        this.restored = true; // the next tap on play loads it again
        this.status = 'paused';
        this.problem = '';
      }
    }
    this.pause();
  }

  seek(ms: number): void {
    const a = this.el();
    const to = Math.min(Math.max(0, ms), this.durationMs || ms);
    this.positionMs = to;
    if (this.castOn) return cast.seek(to);
    if (a.src) a.currentTime = to / 1000;
    this.scheduleSave(false, 300);
  }

  next(): void {
    if (this.book) return this.chapterStep(1);
    const n = Q.advance(this.queue);
    if (!n) return;
    this.queue = n;
    void this.loadCurrent(0, true);
    this.scheduleSave(true);
  }
  previous(): void {
    if (this.book) return this.chapterStep(-1);
    if (this.positionMs > RESTART_AFTER_MS || !Q.previousEntry(this.queue)) return this.seek(0);
    const p = Q.goBack(this.queue);
    if (!p) return;
    this.queue = p;
    void this.loadCurrent(0, true);
    this.scheduleSave(true);
  }
  private async ended(): Promise<void> {
    this.report(true, true);
    if (Q.repeatsCurrent(this.queue)) return void (await this.loadCurrent(0, true));
    // The next song is loaded already (the timer was late, e.g. in a background tab): it starts at once.
    if (this.handover === 'ready') return void (await this.switchNow());
    const n = Q.advance(this.queue);
    if (n) {
      this.queue = n;
      this.scheduleSave(true);
      return void (await this.loadCurrent(0, true));
    }
    if (this.book) this.saveBook(false, true);
    // End of the queue: stays on the last song, paused at the start.
    this.status = 'paused';
    this.positionMs = 0;
    this.audio?.pause();
    if (this.audio) this.audio.currentTime = 0;
    if (this.book) this.bookRest = this.bookMs;
  }

  // --- the queue ---------------------------------------------------------------------------------------

  jumpTo(id: Q.EntryId): void {
    const q = Q.jumpTo(this.queue, id);
    if (!q) return;
    this.queue = q;
    void this.loadCurrent(0, true);
    this.scheduleSave(true);
  }
  removeEntry(id: Q.EntryId): void {
    this.queue = Q.remove(this.queue, id);
    this.queueChanged();
  }
  moveEntry(id: Q.EntryId, to: number): void {
    this.queue = Q.moveEntry(this.queue, id, to);
    this.queueChanged();
  }
  clearUpcoming(): void {
    this.started++;
    this.queue = Q.clearUpcoming(this.queue);
    this.queueChanged();
  }
  toggleShuffle(): void {
    this.queue = Q.setShuffle(this.queue, !this.queue.shuffled);
    this.queueChanged();
  }
  cycleRepeat(): void {
    this.queue = { ...this.queue, repeat: Q.nextRepeat(this.queue.repeat) };
    this.scheduleSave(false);
    this.queueChanged();
  }
  /** The button of a pane; a second press leads back to the song (where the column lies over the page: it goes). */
  showSide(which: Side, over = false): void {
    const same = this.side === which && (!over || this.panel);
    this.panel = over && !same;
    if (!over || !same) this.side = same ? 'song' : which;
    try {
      localStorage.setItem(SIDE, this.side);
    } catch {
      // private mode: the choice lasts for this page
    }
  }
  setVolume(v: number): void {
    this.volume = Math.min(1, Math.max(0, v));
    if (this.castOn) cast.setVolume(this.volume);
    if (this.muted && this.volume > 0) this.toggleMute();
    for (const a of [this.audio, this.spare]) if (a) a.volume = this.volume;
    try {
      localStorage.setItem(VOL, String(this.volume));
    } catch {
      /* no storage: the volume is 100 % again next time */
    }
  }

  setCrossfade(sec: number): void {
    this.crossfadeSec = cleanFade(sec);
    try {
      localStorage.setItem(FADE, String(this.crossfadeSec));
    } catch {
      /* no storage: off again next time */
    }
    this.queueChanged();
  }

  toggleMute(): void {
    this.muted = !this.muted;
    if (this.castOn) cast.toggleMute();
    for (const a of [this.audio, this.spare]) if (a) a.muted = this.muted;
  }

  /** The stored queue of this person, shown paused (no sound before a tap). Called once when the page opens. */
  async restore(): Promise<void> {
    if (this.active) return;
    try {
      const s = await v1.musicQueue();
      if (this.active || s.tracks.length === 0) return;
      this.apart = false;
      this.queue = Q.fromServer(s.tracks, s.index, s.shuffle, s.repeat);
      this.positionMs = s.positionMs;
      this.durationMs = this.now?.durationMs ?? 0;
      this.status = 'paused';
      this.restored = true;
      this.mediaSession();
    } catch {
      /* no queue yet, or the server is away: the player simply stays hidden */
    }
  }

  /** Stops, empties and forgets (the close button of the mini player). */
  close(): void {
    this.token++;
    if (this.castOn) {
      this.castOn = false;
      cast.disconnect();
    }
    this.finishFade();
    this.dropPreload();
    this.report(true, true);
    this.audio?.pause();
    this.audio?.removeAttribute('src');
    this.audio?.load();
    const wasBook = this.book !== undefined;
    this.leaveBook();
    this.queue = Q.emptyQueue();
    this.source = '';
    this.radio = null;
    this.status = 'idle';
    this.open = false;
    this.positionMs = 0;
    this.restored = false;
    if (!wasBook) void v1.clearMusicQueue().catch(() => {});
  }

  // --- the server's copy -------------------------------------------------------------------------------

  private scheduleSave(full: boolean, delayMs?: number): void {
    if (full) {
      this.changedAt = Date.now();
      this.apart = false;
    }
    this.plan(full, delayMs);
  }
  private plan(full: boolean, delayMs?: number): void {
    // a position-only save must not replace a whole-queue save that is still waiting (the first play report did, so a fresh queue never reached the server)
    this.fullPending ||= full;
    clearTimeout(this.saveTimer);
    this.saveTimer = setTimeout(() => {
      const whole = this.fullPending;
      this.fullPending = false;
      void this.save(whole);
    }, delayMs ?? (this.fullPending ? 500 : 1200));
  }
  /** Whether the server has another queue than this page: ours was refused, or did not get there for so long (asleep counts too) that the person may have chosen another one elsewhere. Until the next change here, nothing goes out. */
  private isApart(whole: boolean): boolean {
    if (whole && Date.now() - this.changedAt > GIVE_UP_MS) this.apart = true;
    return this.apart;
  }
  /** The page is going away (pagehide, tab hidden): send what is waiting, and the current place, in a request that outlives the page. */
  flushNow(): void {
    if (!this.active) return;
    clearTimeout(this.saveTimer);
    if (this.book) return this.saveBook(true, false);
    const whole = this.fullPending || this.putting > 0;
    this.fullPending = false;
    this.lastSave = Date.now();
    if (this.isApart(whole)) return;
    if (this.restored && !whole) return; // paused since the reload: nothing changed
    // A request that outlives the page takes 64 KB. A longer queue goes the usual way: a hidden page still gets it there.
    if (whole && this.queue.entries.length > KEEPALIVE_TRACKS) return void this.save(true);
    if (whole) {
      v1.putMusicQueueKeepalive({ ...Q.toServer(this.queue), positionMs: this.positionMs });
      // Nobody hears whether it got there. The last one did not, and the page may only be hidden.
      if (this.lost) this.plan(true, RETRY_MS);
    } else v1.patchMusicQueueKeepalive({ positionMs: this.positionMs, shuffle: this.queue.shuffled, repeat: this.queue.repeat });
  }
  private async save(full: boolean): Promise<void> {
    if (this.book) return this.saveBook(false, false);
    this.lastSave = Date.now();
    if (!this.active || this.isApart(full)) return;
    if (!full) {
      // The queue this place belongs to is not there yet.
      if (this.putting > 0) return this.plan(false);
      // The place alone is not worth a second try: the next one follows.
      return void (await v1.patchMusicQueue({ positionMs: this.positionMs, shuffle: this.queue.shuffled, repeat: this.queue.repeat }).catch(() => {}));
    }
    const of = this.changedAt;
    this.putting++;
    try {
      await v1.putMusicQueue({ ...Q.toServer(this.queue), positionMs: this.positionMs });
      this.lost = false;
    } catch (e) {
      this.lost = true;
      // Changed since: that save brings it.
      if (of !== this.changedAt) return;
      // Only the place would go next, onto the server's old queue: so the whole one is sent again, unless the server refused it.
      if (e instanceof ApiError && e.status >= 400 && e.status < 500) this.apart = true;
      else this.plan(true, RETRY_MS);
    } finally {
      this.putting--;
    }
  }

  /** The play report (also feeds the server's scrobbler): every 10 s, and at pause and end. */
  private report(force: boolean, stopped = false): void {
    if (!this.sessionId || this.book) return;
    const now = Date.now();
    if (!force && now - this.lastReport < 10_000) return;
    this.lastReport = now;
    const id = this.sessionId;
    if (stopped) {
      this.sessionId = '';
      void v1.stop(id, this.positionMs).catch(() => {});
    } else void v1.progress(id, this.positionMs, this.audio?.paused ?? true).catch(() => {});
  }
  private stopReport(): void {
    if (this.sessionId && !this.book) void v1.stop(this.sessionId, this.positionMs).catch(() => {});
    this.sessionId = '';
  }

  // --- lock screen and media keys ----------------------------------------------------------------------

  private mediaSession(): void {
    if (!('mediaSession' in navigator)) return;
    const tr = this.now;
    if (!tr) return;
    const art = tr.cover ? [{ src: new URL(`items/${tr.cover.itemId}/images/primary?maxWidth=512&tag=${encodeURIComponent(tr.cover.tag)}`, new URL('..', new URL('./', location.href))).href, sizes: '512x512' }] : [];
    navigator.mediaSession.metadata = new MediaMetadata({ title: tr.title, artist: trackArtist(tr), album: tr.album?.name ?? '', artwork: art });
    const set = (a: MediaSessionAction, h: MediaSessionActionHandler | null) => {
      try {
        navigator.mediaSession.setActionHandler(a, h);
      } catch {
        /* an action this browser does not know */
      }
    };
    set('play', () => void this.toggle());
    set('pause', () => this.pause());
    set('nexttrack', () => this.next());
    set('previoustrack', () => this.previous());
    set('seekto', (d) => d.seekTime != null && this.seek(d.seekTime * 1000));
    set('seekbackward', this.book ? () => this.skipBook(-SKIP_MS) : null);
    set('seekforward', this.book ? () => this.skipBook(SKIP_MS) : null);
  }
}

export const music = new MusicPlayer();
